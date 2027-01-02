# Notas, responsables y actividad de incidentes

Todo incidente reúne un registro escrito mientras lo trabajas: actualizaciones para tus clientes, notas de trabajo para tu equipo y un feed de actividad de todo lo que ocurrió. Esta página trata la escritura de notas públicas y privadas, a quién llega cada una, el feed del incidente y los propietarios a los que se informa de cada cambio.

:::cards
- [Publicar una nota pública](#publicar-una-nota-pública): Cuenta a los clientes lo que sabes, en la página de estado y por notificación.
- [Cuándo se notifica a los suscriptores](#cuándo-llega-de-verdad-una-nota-pública-a-los-suscriptores): Las comprobaciones que supera una nota pública, y su insignia.
- [El feed del incidente](#el-feed-del-incidente): La cronología de todo lo que ocurrió.
- [Propietarios](#propietarios): Quién es responsable, y qué se le dice.
:::

## Cómo funciona

Parte de lo que escribes es para tus clientes: la actualización que sale en la página de estado a las 02:14 diciendo que has encontrado el despliegue defectuoso. El resto es para tu equipo: la traza de pila que alguien pegó, el gráfico que por fin tuvo sentido, la decisión de conmutar. OneUptime mantiene separados esos dos públicos, y registra ambos en el incidente.

```mermaid title="Quién lee lo que escribes en un incidente"
flowchart TB
    subgraph write["Lo que escribes"]
        direction LR
        public["Nota pública"]
        private["Nota privada"]
    end
    public --> page["Página de<br/>estado y<br/>suscriptores"]
    public --> owners["Propietarios<br/>del incidente"]
    private --> owners
    public --> feed["Feed del<br/>incidente"]
    private --> feed
```

Las **Notas públicas** se publican en tu página de estado y pueden notificar a los suscriptores. Las **Notas privadas** (el modelo `IncidentInternalNote`) se quedan dentro del panel. Por debajo de ambas están el **Feed del incidente**, una cronología de solo anexado que registra todo lo que le ocurrió al incidente, y la lista de **Propietarios**, que decide a quién se informa.

Todo cuelga del menú lateral del incidente: **Notas → Notas públicas**, **Notas → Notas privadas** y **Equipo → Propietarios**. El feed vive en la página **Vista general** del incidente.

## Notas públicas frente a notas privadas

Los dos tipos de nota se parecen en el panel y se comportan de forma muy distinta.

|                              | Nota pública                                                        | Nota privada                                                    |
| ---------------------------- | ------------------------------------------------------------------- | --------------------------------------------------------------- |
| Modelo                       | `IncidentPublicNote`                                                | `IncidentInternalNote`                                          |
| Se muestra en páginas de estado | Sí, como parte de la cronología del incidente                    | Nunca: nada en la aplicación de páginas de estado las lee       |
| Hora de publicación          | `postedAt`, que puedes fijar tú mismo                               | Ninguna: se marca y ordena por `createdAt`                      |
| Notifica a los suscriptores  | Cuando **Notificar a los suscriptores de la página de estado** está activado | Nunca: no tiene ningún campo de suscriptores           |
| Adjuntos accesibles por      | Los visitantes de la página de estado, mediante una ruta de la página de estado | Solo la API autenticada del panel                     |
| Notifica a los propietarios  | Sí                                                                  | Sí                                                              |

**Qué significa de verdad «privada».** Significa «no publicada en la página de estado», no «restringida a un grupo más pequeño de personas». Los roles predefinidos que pueden leer un incidente leen ambos tipos de nota, así que cualquiera que pueda leer el incidente suele poder leer sus notas privadas; en un rol personalizado son permisos distintos, **Read Incident Status Page Note** y **Read Incident Internal Note**. Si necesitas restringir quién puede ver un incidente en absoluto, usa el indicador **Incidente privado** (`isPrivate`) del propio incidente, que oculta el incidente en todas las páginas de estado y lo limita a los usuarios propietarios del incidente, los miembros de sus equipos propietarios, y los Administradores del proyecto y Propietarios del proyecto. Un incidente privado no admite ninguna nota pública: consulta [Los incidentes privados solo admiten notas privadas](#los-incidentes-privados-solo-admiten-notas-privadas).

**Los propietarios ven ambas.** La tarea de notificación a propietarios consulta juntas las notas públicas y las privadas. Una nota privada es privada para tus suscriptores, no para las personas que responden.

| Si quieres…                                                   | Elige            |
| ------------------------------------------------------------- | ---------------- |
| Contar a los clientes lo que sabes y cuándo sabrás más        | **Nota pública** |
| Poner fecha anterior a una actualización que ya enviaste por otro lado | **Nota pública** |
| Registrar una hipótesis, un comando que ejecutaste o un callejón sin salida | **Nota privada** |
| Adjuntar un volcado de memoria o una captura de un panel interno | **Nota privada** |

## Publicar una nota pública

:::steps
### Abrir las notas públicas

Abre el incidente y elige **Notas → Notas públicas** en su menú lateral. El editor que hay sobre las notas dice quién leerá la nota antes de que la publiques: **Public · Visible on your status page**, o **Public · No status page shows this incident yet** mientras ninguna página de estado muestre el incidente.

### Escribir la actualización

Escribe la nota en Markdown, o empieza desde una de tus **Plantillas** o desde **Redactar con IA**. Añade archivos con **Adjuntar** si los suscriptores deben verlos.

### Decidir a quién se avisa

Deja **Notificar a los suscriptores de la página de estado** marcada para notificar a los suscriptores, o desmárcala para publicar sin hacer ruido. **Se notificará a**, debajo, muestra a qué páginas de estado llegará la nota, y **Vista previa** muestra el correo que recibirán.

### Publicarla

Haz clic en **Publicar actualización**, o pulsa Ctrl+Intro (⌘+Intro en un Mac). La nota aparece arriba de la lista, con una insignia que sigue su notificación.
:::

El mismo editor se abre en la parte superior del feed del incidente, en la página **Vista general** del incidente (consulta [El feed del incidente](#el-feed-del-incidente)), así que una nota se escribe igual desde cualquiera de los dos sitios.

| Control                                                | Propósito                                                                                                                                     |
| ------------------------------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------- |
| La nota                                                | El cuerpo, en Markdown. Obligatorio.                                                                                                          |
| **Plantillas**                                         | Inserta una de tus plantillas de notas en la nota, después de lo que ya has escrito. Consulta [Plantillas de notas](#plantillas-de-notas).         |
| **Redactar con IA**                                    | Redacta la nota a partir del incidente, para que la edites. Consulta [Generar una nota con IA](#generar-una-nota-con-ia).                   |
| **Adjuntar**                                           | Archivos compartidos con los suscriptores en la página de estado. Opcional.                                                                   |
| **Publicada ahora**                                         | Cuándo dice la nota que se publicó: el momento en que la publicas, salvo que elijas aquí una hora anterior, en tu zona horaria actual.        |
| **Notificar a los suscriptores de la página de estado** | Casilla. Activada por defecto, salvo que el incidente se declarara sin notificar a los suscriptores; entonces empieza desactivada. Desactívala para publicar sin hacer ruido. |

**Una nota que empiezas se conserva hasta que la publicas.** Mientras escribes, el editor dice **Borrador guardado**: tu navegador guarda el texto de la nota, su hora de publicación y tu elección sobre los suscriptores, por separado para cada incidente y cada tipo de nota. **Cerrar** pliega el editor sin preguntar, y puedes salir de la página o cerrar la pestaña y seguir donde lo dejaste, desde el feed o desde la página de notas. El borrador desaparece cuando lo publicas, cuando eliges **Descartar borrador**, cuando cierras sesión y, por sí solo, siete días después de tu último cambio. Los archivos añadidos con **Adjuntar** no se guardan: tras recargar la página, añádelos de nuevo.

**Los incidentes silenciosos siguen en silencio.** Si un incidente se declaró con **Notificar a suscriptores de la página de estado** desactivado (o como incidente privado), a sus suscriptores nunca se les avisó de él, así que una nota pública no debería ser lo primero que oigan. En un incidente así la casilla empieza desactivada, con una línea debajo que explica por qué. Puedes marcarla de todos modos para notificar a los suscriptores esa nota. Las notas publicadas sin una elección explícita siguen la misma regla: las notas de Slack y Microsoft Teams, los flujos de trabajo y las solicitudes a la API que omiten `shouldStatusPageSubscribersBeNotifiedOnNoteCreated`. Un `true` o un `false` explícitos siempre se respetan. Las notas públicas de los [eventos de mantenimiento](/docs/status-pages/subscribers#eventos-de-mantenimiento) y de los [episodios de incidente](/docs/status-pages/subscribers#episodios-de-incidentes) siguen una regla parecida, según si el propio evento o episodio notificó a los suscriptores al crearse. Un incidente o episodio privado no admite ninguna nota pública.

**Ver a quién llegará la nota.** Mientras **Notificar a los suscriptores de la página de estado** está marcada, una línea **Se notificará a** debajo lista las páginas de estado a las que irá la nota, con un número de suscriptores «hasta» por canal, y las páginas que listan los monitores del incidente pero no recibirán aviso, con el motivo. Cuando no se avisará a nadie no muestra nada, salvo que el motivo sea el alcance de páginas de estado del incidente; por qué no se avisará a nadie (el incidente está oculto, ninguna página de estado lo muestra o las páginas que lo muestran no envían nada) lo dice la línea bajo la casilla. Sigue el alcance de páginas de estado del incidente, así que una nota en un incidente limitado a dos páginas de sede dice que llegará a esas dos. Consulta [Una página de estado por audiencia](/docs/status-pages/one-status-page-per-audience).

**Ver qué recibirán.** Junto a la misma casilla, **Vista previa** muestra el correo que recibirán los suscriptores de cada una de esas páginas de estado por la nota que estás escribiendo, y qué plantilla usa y por qué. Se queda en gris hasta que la nota tiene algo de texto. **Enviarme una prueba** envía ese correo a la dirección de tu propia cuenta, y a nadie más. Consulta [Suscriptores y anuncios](/docs/status-pages/subscribers#previsualizar-el-correo-antes-de-enviarlo).

> [!TIP]
> **La hora de publicación es la marca de tiempo real de la nota.** Las páginas de estado ordenan y muestran las notas públicas por `postedAt`, no por cuándo las escribiste; así que, si estás poniendo al día la página de estado con una actualización que enviaste hace 40 minutos, elige **Publicada ahora** y fija cuándo ocurrió de verdad. Si una nota llega por la API (`/api/incident-public-note`) sin hora, OneUptime le pone la hora actual.

Cada nota muestra quién la escribió, su hora de publicación, el Markdown renderizado con sus adjuntos y, en su cabecera, en qué punto está su notificación a los suscriptores. **Buscar notas…** encuentra notas por lo que dicen, y el feed se puede leer de más reciente a más antiguo o al revés. Los enlaces a otros sitios y a los adjuntos se abren en una pestaña nueva. Las líneas que empiezan por `>` se muestran como una cita; empiécela con una línea propia, `> [!NOTE]`, `> [!TIP]` o `> [!WARNING]`, para mostrarla en cambio como un recuadro destacado.

## Publicar una nota privada

**Notas → Notas privadas** es deliberadamente más sencilla. Es el mismo editor, que dice **Privado · Solo quien puede ver este incidente puede leer esto**, con la nota, **Plantillas**, **Redactar con IA** y **Adjuntar** para archivos, que solo puede abrir quien puede leer la nota. La línea **Escribe una nota privada…**, en la parte superior del feed del incidente, lo abre ahí mismo. Por la API, las notas privadas son `/api/incident-internal-note`.

Sin hora de publicación ni casilla de suscriptores: la nota se marca con la hora en que se crea.

Ambos tipos de nota se escriben en el editor de Markdown, que anida elementos de lista con **Aumentar sangría** y **Disminuir sangría** —o Tab y Mayús+Tab— y conserva las listas, los enlaces y el formato de lo que pegas desde Word, Google Docs u otra página de OneUptime. Ctrl+Z deshace una sangría aumentada o disminuida, y en modo visual también los bloques y los pegados que insertó el editor, en orden con lo que escribiste. Un bloque de código copiado de una nota se vuelve a pegar como bloque de código, y una palabra copiada de uno, como código en línea. Consulta [Declarar un incidente](/docs/incidents/declaring-incidents#paso-1-detalles-del-incidente).

## Los incidentes privados solo admiten notas privadas

Un incidente privado no está en ninguna página de estado ni avisa a ningún suscriptor (consulta [Mantener un incidente fuera de la página de estado](/docs/incidents/states-and-severities#mantener-un-incidente-fuera-de-la-página-de-estado)), así que una nota pública en él no llegaría a nadie de aquellos para quienes se escribió. OneUptime no la ofrece:

- **Su página de notas públicas** dice «Este incidente es privado, así que no se le pueden añadir notas públicas. Usa una nota privada.» donde estaba el editor, con un botón **Añadir nota privada** que abre sus notas privadas. En el editor de la parte superior de su feed, **Público** está bloqueado y dice lo mismo.
- **Al cambiar su estado**, el diálogo pliega una nota privada bajo **Añadir una nota privada** en lugar de la pública y no pregunta por los suscriptores. La acción masiva **Cambiar estado** añade su nota como nota privada a cada incidente privado que mueve y no avisa a nadie de ellos.
- **En Slack y Microsoft Teams**, un 📣 o 📢 en un mensaje de su canal guarda el mensaje como nota privada, y la confirmación dice por qué.
- **A través de la API, los flujos de trabajo y OneUptime AI**, una nota pública en él se rechaza con la misma frase, y un cambio de estado enviado con una se rechaza entero, así que el estado no cambia. Los recordatorios de notas públicas de una regla de SLA esperan hasta que vuelva a ser público; sus recordatorios privados se publican como siempre.

Las notas públicas publicadas antes de que el incidente se hiciera privado se quedan. Puedes seguir leyéndolas, editándolas y eliminándolas, pero nada ofrece avisar de ellas a los suscriptores. Vuelve a hacer público el incidente y activa **Visible en la página de estado**, y aparecerán de nuevo en sus páginas de estado, y se podrán añadir notas públicas nuevas. Los episodios de incidente funcionan igual.

## Adjuntos en las notas

Ambos tipos de nota aceptan archivos adjuntos con el botón **Adjuntar** del editor, y ambos muestran bajo el cuerpo de la nota una lista de adjuntos con un enlace **Download attachment** por archivo.

Donde se separan es en quién puede obtener el archivo:

- **Los adjuntos de las notas públicas** los pueden descargar los visitantes de la página de estado mediante una ruta de la página de estado, junto con la propia nota.
- **Los adjuntos de las notas privadas** solo son accesibles mediante la API autenticada del panel. No hay ninguna ruta de página de estado para ellos.

Eso convierte los adjuntos en la misma decisión pública/privada que el texto de la nota. Una imagen de la cronología pensada para clientes va en una nota pública; un volcado de configuración, en una privada.

Las imágenes siguen la misma decisión. Una imagen que pegas o sueltas en una nota, o que añades con **Subir imagen**, se guarda en el proyecto del incidente y se muestra dentro de la nota, y quién puede verla depende de la nota:

- **En una nota privada** —o en una nota pública antes de publicarse—, una imagen solo se muestra a los miembros del proyecto que pueden leer la nota, u otro registro que muestre la imagen, con la sesión iniciada como exija el proyecto, y a la persona que la añadió. Un miembro cuyo rol solo lee monitores no la ve, ni siquiera con su dirección. Cualquier otra persona que abra su dirección no ve nada, como si no hubiera imagen.
- **En una nota pública**, una imagen se muestra a todos los que pueden ver la nota: en la página de estado y en los correos que reciben sus suscriptores. Una nota pública se muestra con su incidente, nunca sin él: mientras el incidente está oculto en las páginas de estado o es privado, las imágenes de sus notas también se muestran solo a los miembros del proyecto que pueden leerlas.

Toda subida empieza siendo privada, tanto desde el panel como desde la API. Una imagen solo es visible para todo el mundo mientras algo que muestran tus páginas de estado la contiene: una nota pública mientras su incidente, episodio o evento de mantenimiento se muestra en las páginas de estado, un anuncio desde que empieza a mostrarse, la descripción del incidente mientras el incidente está **Visible en la página de estado** y no es privado, su post mortem una vez que también se publica allí, la descripción de un episodio o de un evento de mantenimiento mientras se muestra en las páginas de estado (nunca mientras el episodio es privado), y las descripciones de vista general, de grupo y de recurso de la propia página de estado. Cuando eso deja de ocurrir —el incidente se oculta o se hace privado, la imagen se quita del texto, se elimina la nota o el incidente—, la imagen vuelve a ser privada, salvo que otra cosa que muestran tus páginas de estado la siga conteniendo. La descripción y el mensaje de agradecimiento de un formulario muestran sus imágenes a todo el mundo de la misma forma, mientras el formulario acepta envíos.

Una imagen privada sigue lo que el miembro puede leer, dondequiera que se muestre: en una nota, una descripción, una plantilla, un campo personalizado o los ajustes de incidente de un monitor, un miembro la ve cuando puede leer uno de los registros que la muestran. Una imagen que ya no muestra ningún registro —quitada del texto, o eliminada su nota o su incidente— solo se muestra a la persona que la añadió, así que quitar una imagen es la forma de retirarla. La persona que añadió una imagen siempre la ve, lo que la mantiene visible mientras escribe, antes de que se guarde la nota.

Leer una nota mediante la API, Terraform o un flujo de trabajo solo lista los adjuntos que quien lee puede abrir: archivos del proyecto de la nota y archivos públicos. Un adjunto que una nota nombra de otro proyecto se omite de la lista, como si la nota no lo tuviera.

## Generar una nota con IA

El editor tiene un botón **Redactar con IA**, en ambas páginas de notas y en la parte superior del feed. Envía el incidente al [proveedor de LLM](/docs/ai/llm-provider) de tu proyecto y deja el Markdown generado en la nota, donde lo editas antes de publicar: nada se publica automáticamente.

| Diálogo                                | Qué escribe                                                          | Plantillas                                                        |
| -------------------------------------- | -------------------------------------------------------------------- | ----------------------------------------------------------------- |
| **Generar nota pública con IA**        | Una nota para clientes, a partir de un análisis de los datos del incidente. | **Status Update**, **Resolution Notice**, **Maintenance Update** |
| **Generar nota privada con IA**        | Una nota técnica interna.                                            | **Investigation Update**, **Technical Analysis**, **Shift Handoff** |

Detrás del botón, el panel hace una petición a `/incident/generate-note-from-ai/{incidentId}` con la plantilla elegida y un tipo de nota `public` o `internal`.

Lo que se envía es el texto del incidente. Una imagen o un archivo incrustado en él —una captura de pantalla pegada en la descripción, por ejemplo— se sustituye por una breve indicación como `[image omitted: PNG, 340 KB]`, y cada campo de texto se recorta a 16.000 caracteres, para que un único pegado grande nunca desplace al resto. El incidente en sí conserva sus imágenes.

## Plantillas de notas

Si tu equipo escribe las mismas tres actualizaciones en cada interrupción, guárdalas una vez. El menú **Plantillas** del editor las lista, en ambas páginas de notas y en la parte superior del feed, y elegir una la inserta en la nota.

Las plantillas se comparten entre notas públicas y privadas: una sola lista de plantillas sirve para ambas, y la misma plantilla puede insertarse en cualquiera de los dos tipos de nota.

Los marcadores de una plantilla —`{{incident.title}}`, `{{incident.state}}`, `{{incident.customFields.impact}}` y los demás que se listan en [Plantillas de notas](/docs/incidents/settings#plantillas-de-notas)— se rellenan con los valores actuales del incidente cuando la eliges, tanto en las páginas de notas como en los diálogos **Reconocer** y **Resolver**. Lo que ya habías escrito nunca cambia, y un marcador sin valor se queda tal cual.

> [!IMPORTANT]
> Lee la nota rellenada antes de publicar una pública: `{{incident.affectedStatusPages}}` nombra cada página de estado a la que llega el incidente, y los suscriptores de todas ellas la leen.

Las gestionas en **Incidentes → Ajustes → Plantillas y notas → Plantillas de notas**: la tarjeta se titula **Plantillas de notas públicas o privadas para incidentes** y su formulario es de una sola página: **Nombre de la plantilla** y **Descripción de la plantilla**, ambos obligatorios, y luego el cuerpo. Antes de que tengas alguna, el menú **Plantillas** lo dice y enlaza allí.

## Publicar notas desde Slack o Microsoft Teams

Si has conectado un espacio de trabajo, los respondedores nunca tienen que salir del canal. Tanto Slack como Microsoft Teams ofrecen una acción para añadir una nota que abre un diálogo con un desplegable **Note Type** —**Public Note** (publicada en la página de estado) o **Private Note** (solo puede leerla quien puede ver el incidente)— y un cuadro de texto **Note**, y escribe el resultado directamente en el incidente. En un incidente privado no pide **Note Type** y añade una nota privada: consulta [Los incidentes privados solo admiten notas privadas](#los-incidentes-privados-solo-admiten-notas-privadas).

Tres detalles que conviene conocer:

- **Protección contra duplicados** — cada nota registra el mensaje de Slack del que procede (`postedFromSlackMessageId`, con el formato `channel_id:message_ts`), así que varias personas que reaccionan al mismo mensaje producen una nota, no cinco.
- **Las notas hacen eco** — publicar cualquiera de los dos tipos de nota también envía un mensaje al canal del incidente conectado, porque el elemento del feed de la nota se crea con la notificación del espacio de trabajo activada. Una nota pública que espera aprobación se envía allí una vez publicada: consulta [Aprobación de notas públicas](#aprobación-de-notas-públicas).
- **Se publica en nombre de quien la pidió** — una nota del diálogo o de una reacción se publica con los permisos de OneUptime de esa persona, así que necesita su permiso para publicar ese tipo de nota en el incidente. Cuando se rechaza, se le dice por qué —en un mensaje directo en Slack, y en la conversación en Microsoft Teams (en el hilo del mensaje, para una reacción)— y no se publica nada.

## Cuándo llega de verdad una nota pública a los suscriptores

Crear una nota pública con **Notificar a suscriptores de la página de estado** activado no garantiza por sí solo que salga un correo. La nota tiene que superar una cadena de comprobaciones, y cada fallo registra un motivo concreto en lugar de dar un error:

```mermaid title="Las comprobaciones que supera una nota pública antes de que los suscriptores se enteren"
flowchart TB
    note["Nota pública publicada"] --> box{"¿Casilla Notificar activada?"}
    box -->|No| skipped["Suscriptores no notificados"]
    box -->|Sí| incident{"¿Incidente en páginas de estado?"}
    incident -->|No| skipped
    incident -->|Sí| pages{"¿Página dentro del alcance?"}
    pages -->|No| skipped
    pages -->|Sí| prefs{"¿Suscriptor apuntado?"}
    prefs -->|Sí| sent["Mensaje enviado"]
```

1. **Notificar a suscriptores de la página de estado** debe estar activado. Si no lo está, la nota se marca como omitida en el momento en que se crea. Empieza desactivado en los incidentes que se declararon sin notificar a los suscriptores.
2. La nota debe pertenecer a un incidente que todavía existe.
3. El incidente debe tener al menos un monitor adjunto: sin monitores no hay ningún recurso de página de estado hacia el que encaminar la nota.
4. El indicador **Visible en la página de estado** (`isVisibleOnStatusPage`) del incidente debe ser true, y el incidente no debe ser privado (`isPrivate`). Un incidente privado se oculta en todas las páginas de estado, diga lo que diga el indicador; consulta [Mantener un incidente fuera de la página de estado](/docs/incidents/states-and-severities#mantener-un-incidente-fuera-de-la-página-de-estado).
5. Cada página de estado a la que llega el incidente debe tener **Mostrar incidentes** (`showIncidentsOnStatusPage`) activado. Las páginas a las que llega son las que listan sus monitores, acotadas a las páginas a las que está limitado el incidente, si las hay. Un incidente que no está limitado a ninguna página omite las páginas que solo muestran incidentes limitados a ellas. Consulta [Una página de estado por audiencia](/docs/status-pages/one-status-page-per-audience).
6. Cada suscriptor debe cumplir sus propias preferencias: no estar dado de baja, y estar suscrito a este recurso y al tipo de evento `Incident` allí donde la página deja elegir a los suscriptores.

> [!NOTE]
> **Las notificaciones no son instantáneas.** La tarea que las envía se ejecuta una vez por minuto, así que cuenta con hasta un minuto aproximadamente entre guardar la nota y que salga el correo. Eso es lo que significa **Se notificará a los suscriptores en breve** en una nota, y **Se enviará pronto** en las notificaciones propias del incidente.

La cabecera de una nota pública sigue todo el recorrido con una insignia. Haz clic en ella para ver el mensaje de estado de la notificación, que dice qué ocurrió:

| Insignia                                      | Qué significa                                                                                                                                     |
| --------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Suscriptores no notificados**               | No se envió nada: la nota se publicó con **Notificar a suscriptores de la página de estado** desmarcado, o se cerró una de las barreras anteriores. El motivo queda registrado. |
| **Se notificará a los suscriptores en breve** | En cola, esperando la próxima ejecución de la tarea de envío.                                                                                     |
| **Notificando a los suscriptores**            | La tarea está recorriendo la lista de suscriptores.                                                                                               |
| **Suscriptores notificados**                  | Se envió el mensaje de cada suscriptor. El mensaje de estado lista, por página de estado, cuántos salieron por cada canal.                        |
| **La notificación falló**                     | No se le envió a todos los suscriptores, o la tarea se detuvo con un error. El mensaje de estado dice cuál de las dos.                            |

**Enviado significa enviado.** La tarea espera cada mensaje: un correo o un SMS cuenta como enviado en cuanto el servidor de correo o el proveedor de SMS lo ha aceptado, y un mensaje de Slack, Microsoft Teams o webhook, en cuanto el otro extremo ha respondido. Un mensaje rechazado, con error o sin respuesta en 4 minutos cuenta como fallido, y un solo fallo cambia la insignia a **La notificación falló**; a los demás suscriptores se les sigue enviando. El mensaje de estado dice entonces algo como `Not every subscriber was sent this notification: 2 of 61 messages failed. Site 03: 41 email sent. Site 07: 16 email, 2 SMS sent; 2 email failed.` «Enviado» llega hasta donde OneUptime puede ver: un servidor de correo todavía puede devolver un correo más tarde.

:::details Páginas grandes y envíos largos
Los suscriptores de una página de estado se recorren hasta llegar a todos, y hay 20 mensajes en curso a la vez. La insignia sigue en **Notificando a los suscriptores** hasta entonces, y al hacer clic en ella se ve cuántos mensajes se han enviado hasta ahora. Un envío cuyo servidor se reinicia o deja de responder a mitad de camino continúa por sí solo con los suscriptores que aún no lo recibieron. Consulta [Suscriptores y anuncios](/docs/status-pages/subscribers#comprobar-lo-que-se-envió).
:::

### Volver a enviar la notificación de una nota

Haz clic en la insignia de notificación de una nota para ver qué ocurrió. Una nota cuya notificación falló ofrece **Reintentar notificación**, y una cuya notificación salió ofrece **Reenviar notificación**. Ambas preguntan antes: la confirmación lista las páginas de estado a las que llegaría ahora la nota, con un número «hasta» por canal, o dice que no llegaría a nadie, y explica qué ocurre. Cualquiera de las dos devuelve la nota al estado pendiente para que la siguiente ejecución la recoja. **Reenviar notificación** la envía a todas las páginas de estado a las que llega ahora el incidente, incluidos los suscriptores que ya la recibieron. **Reintentar notificación** la envía solo a los suscriptores que aún no la recibieron, salvo que marques **Enviarla de nuevo a todos los suscriptores, incluidos los que ya la recibieron**. Si cambiaste las páginas a las que está limitado el incidente desde que se publicó la nota, va a las páginas a las que está limitado ahora. Una nota publicada con **Notificar a suscriptores de la página de estado** desmarcado no ofrece ninguna de las dos, porque nunca se pensó para enviarse, y no se ofrece ninguna mientras una notificación sigue en cola o enviándose. Las notas públicas de los eventos de mantenimiento y de los episodios de incidente conservan **Reintentar notificación** solo tras un fallo.

Volver a enviar la notificación de una nota cuenta a cada suscriptor lo que dice la nota, igual que al publicarla, así que necesita el permiso para publicar notas públicas que notifican a los suscriptores además del permiso para editar notas públicas. Por la API es la misma actualización que hace el panel, que vuelve a poner `subscriberNotificationStatusOnNoteCreated` en `Pending`; se rechaza para quien no tenga esos permisos, para una nota publicada sin notificar a los suscriptores, y mientras se está enviando la notificación de la nota.

:::details Cómo se reanuda la notificación de «creado» del incidente
La notificación de «creado» del incidente guarda además un registro de las páginas de estado a las que envió por completo, y **Reintentar** en la **Vista general** del incidente las omite. En las demás páginas continúa con los suscriptores que aún no la recibieron. La confirmación de **Reintentar** ofrece **Enviarla de nuevo a todas las páginas de estado, incluidas las ya alcanzadas**, que la convierte en **Reenviar a todas las páginas**, y **Reenviar** tras un éxito la envía de nuevo a todas las páginas. Consulta [Una página de estado por audiencia](/docs/status-pages/one-status-page-per-audience#añadir-páginas-de-estado).
:::

### Editar una nota pública

**Editar una nota pública es silencioso salvo que lo pidas.** El formulario de edición de la nota tiene una casilla **Notificar a los suscriptores sobre esta actualización**, desmarcada cada vez. Márcala para un cambio que los suscriptores necesitan conocer y reciben la nota editada, marcada como actualización; la nota muestra entonces una segunda insignia para la actualización junto a la original, con su propio **Reintentar notificación** tras un fallo:

| Insignia de actualización                  | Qué significa                                       |
| ------------------------------------------ | --------------------------------------------------- |
| **Actualización en cola**                  | Esperando la próxima ejecución de la tarea de envío. |
| **Enviando actualización**                 | La tarea está recorriendo la lista de suscriptores. |
| **Actualización enviada**                  | A cada suscriptor se le envió la nota editada.      |
| **Error al enviar la actualización**       | No se le envió a todos los suscriptores.            |
| **Actualización no enviada**               | Una de las barreras anteriores la detuvo.           |

Una actualización enviada no se vuelve a ofrecer: edita la nota con la casilla marcada para enviar el texto más reciente, o reenvía la propia nota. Si la notificación original todavía no se ha enviado, no sale ninguna actualización aparte: la original lleva la edición. Si se está enviando en ese momento, la actualización espera a que termine y luego sale. La casilla y el **Reintentar notificación** de la actualización necesitan los mismos permisos que volver a enviar la notificación de la nota; sin ellos aún puedes editar la nota, sin notificar a nadie. Consulta [Suscriptores y anuncios](/docs/status-pages/subscribers#avisar-a-los-suscriptores-de-una-edición).

El mensaje real que reciben los suscriptores sale de una plantilla por página de estado y por canal: correo electrónico, SMS, Slack y Microsoft Teams tienen cada uno su propia plantilla para el evento **Nota de incidente creada**, con variables para el nombre y la URL de la página de estado, el enlace de detalles, los recursos afectados, la gravedad y el título del incidente, el cuerpo de la nota, las etiquetas del incidente, sus páginas de estado afectadas y sus campos personalizados, y un enlace de baja propio de cada suscriptor. Los mensajes predeterminados de correo, Slack y Microsoft Teams también listan los campos personalizados del incidente marcados con **Incluir en las notificaciones a suscriptores**, con sus valores actuales. Consulta [Suscriptores y anuncios](/docs/status-pages/subscribers) para ver cómo se configuran esas plantillas y canales.

## Aprobación de notas públicas

Un proyecto puede hacer que sus notas públicas se aprueben antes de que los clientes las lean, para que alguien revise una actualización, por ejemplo sobre una brecha de seguridad, antes de que salga. La aprobación está desactivada hasta que un Propietario del proyecto o un Administrador del proyecto la activa y elige quién aprueba: en **Incidentes → Ajustes → Plantillas y notas → Aprobación de notas públicas** para los incidentes y los episodios de incidente, y en **Mantenimiento programado → Ajustes → Aprobación de notas públicas** para los eventos de mantenimiento. Consulta [Aprobación de notas públicas](/docs/incidents/settings#aprobación-de-notas-públicas).

Mientras está activada, el editor dice que la nota se publica una vez aprobada y nombra a quién la aprueba, y **Publicar actualización** pasa a ser **Enviar para aprobación**. La nota se guarda con la insignia **Esperando aprobación** y muestra debajo quién puede aprobarla y, si hay varios pasos, a cuál espera. Hasta que se aprueba, una nota:

- no aparece en ninguna página de estado, ni en ninguno de sus feeds RSS y Atom;
- no avisa a ningún suscriptor: su notificación sale cuando se publica, si **Notificar a los suscriptores de la página de estado** estaba marcado. Consulta [Notas públicas pendientes de aprobación](/docs/status-pages/subscribers#notas-públicas-pendientes-de-aprobación);
- no se publica en los canales de Slack, Microsoft Teams, Mattermost o Matrix del incidente, y sus propietarios solo se enteran de ella cuando se publica;
- no inicia ningún flujo de trabajo y queda fuera de lo que lee OneUptime AI, así que nunca aparece en una nota redactada;
- solo muestra sus imágenes a los miembros del proyecto.

Toda nota pública nueva espera, se escriba donde se escriba: en el panel, a través de la API, desde un flujo de trabajo u OneUptime AI, desde Slack, Microsoft Teams o Mattermost, con el recordatorio de una regla de SLA o con un cambio de estado.

**Aprobar y rechazar.** Las personas que nombra el paso al que espera una nota, y los miembros de los equipos que nombra, ven **Aprobar** y **Rechazar** en la nota, y se enteran de que espera mediante los ajustes de notificación que eligieron: consulta [Aprobación de notas públicas](/docs/notifications/notification-settings#aprobación-de-notas-públicas). En el último paso, **Aprobar** pasa a ser **Aprobar y publicar**, y la nota se publica en el acto, con la fecha del momento en que se publica, salvo que su hora se eligiera al escribirla. Una vez publicada, lleva la insignia **Aprobado** y una línea que nombra a quién la aprobó, y su entrada en el feed y su mensaje en los canales del incidente terminan con los mismos nombres. **Rechazar** pregunta **¿Por qué la rechazas?**, y quien escribió la nota ve el motivo. Nadie aprueba ni rechaza una nota que envió, nadie aprueba dos pasos de la misma nota, y una clave de API no aprueba nada: quienes aprueban son personas.

**Enviarla de nuevo.** Una nota rechazada sigue fuera de las páginas de estado, marcada como **Rechazado**. Quien pueda editarla puede cambiarla, o enviarla tal cual con **Enviar de nuevo para aprobación**; en ambos casos su aprobación vuelve a empezar desde el primer paso. Editar una nota que todavía espera también reinicia su aprobación: una aprobación es de las palabras que se le presentaron.

**Editar una nota publicada.** Una edición también espera. El formulario de edición lo indica, y **Enviar la edición para aprobación** la guarda. Las páginas de estado siguen mostrando la nota tal como se aprobó, la nota muestra la edición bajo **Edición propuesta**, marcada como **Edición pendiente de aprobación** o, una vez rechazada, **Edición rechazada**, y **Retirar la edición** la descarta. Los archivos de una nota publicada no pueden cambiar mientras la aprobación esté activada: publica en su lugar una nota nueva con los archivos. Una edición enviada mientras alguien decide sobre la nota no se guarda: actualiza la página y vuelve a hacerla.

**Desactivar la aprobación.** Desde entonces, las notas nuevas se publican en cuanto se envían. Una nota que aún esperaba, o que fue rechazada, ofrece **Publicar ahora** a quien pueda editarla, lo que la publica tal cual, sin aprobación, y el feed lo indica.

**Desde Slack, Microsoft Teams y Mattermost.** El formulario para añadir una nota dice que una nota pública se publica en la página de estado una vez aprobada. Quien envía una se entera de que se envió para aprobación y de a quién espera: en un mensaje que solo esa persona ve en Slack y Mattermost, y en la conversación en Microsoft Teams. Una nota guardada a partir de una reacción 📣 o 📢 dice lo mismo en su confirmación. El canal se entera de la nota cuando se publica.

**Aprobar desde Slack, Microsoft Teams y Mattermost.** Quienes aprueban y activan Slack, Microsoft Teams o Mattermost para **Aprobación de notas públicas** en **Ajustes de usuario → Ajustes de notificaciones** reciben allí la nota, en un mensaje directo de OneUptime: quién la envió, el paso que espera y botones para aprobarla, rechazarla o abrirla en OneUptime. Una pulsación decide como la cuenta de OneUptime a la que está conectada su cuenta de chat, con las mismas reglas que los botones de la nota, y un rechazo también necesita un motivo. Solo esa persona ve la respuesta. Si alguien decidió antes, o la nota o sus pasos cambiaron después de enviarse el mensaje, no se decide nada y la respuesta dice qué pasó. Una vez decidida la nota, el mensaje de cada aprobador sobre ella cambia para decir qué pasó y solo conserva su enlace a OneUptime. Cuando los pasos de aprobación cambian mientras espera, los mensajes sobre un paso al que ya no espera cambian igual, y también el de cualquiera a quien su paso ya no pregunta; las personas a las que espera ahora reciben su propio mensaje, con los botones. Consulta [Slack](/docs/workspace-connections/slack), [Microsoft Teams](/docs/workspace-connections/microsoft-teams) y [Mattermost](/docs/workspace-connections/mattermost).

El feed registra cada paso como una entrada `PublicNoteApproval`: una nota enviada para aprobación, aprobada o rechazada, una edición retirada o una nota publicada sin aprobación. Estas entradas no se publican en los canales de chat; la nota publicada, sí.

## El feed del incidente

La tarjeta **Feed del incidente** está al final de la columna izquierda de la página **Vista general** del incidente. Es la historia del incidente como una cronología. Cada día tiene un encabezado con su fecha, indica cuándo es hoy o ayer, y nombra la zona horaria de las horas: la de tus ajustes de usuario o, si no, la de tu navegador. Cada elemento muestra la hora a la que ocurrió, salvo que el elemento de arriba ocurriera en el mismo minuto, y durante la última hora, hace cuánto; pasa el ratón por la hora para ver la fecha y la hora completas. Junto a la hora están el icono del tipo de elemento y una frase que empieza con el avatar y el nombre de quien lo causó. Lo que alguien escribió, como una nota o una causa raíz, aparece aparte en una tarjeta bajo esa frase. Tres o más elementos del mismo tipo seguidos en menos de cinco minutos, como actualizaciones de guardia, notificaciones a propietarios o suscriptores o reglas ejecutadas, se pliegan bajo el primero, detrás de un botón que muestra el resto. Por defecto, los elementos más recientes están arriba.

Algunos elementos llevan detalles adicionales —una notificación a propietarios nombra, por ejemplo, a los propietarios a los que llegó y a los que no, con el motivo, y una notificación a suscriptores lista cada página de estado a la que fue, con el número de mensajes enviados y fallidos en cada canal y el asunto con el que salió su correo, seguido, cuando envió alguno, de los valores de campos personalizados que puso en un mensaje, en **Custom fields sent**—. Esos detalles se despliegan bajo el elemento: **Mostrar propietarios** en una notificación a propietarios, **Mostrar el informe completo** en la causa raíz que publicó una investigación de IA y **Mostrar detalles** en los demás. **Ocultar detalles** los vuelve a plegar.

Las notas se escriben en la parte superior de la tarjeta, en el editor de las páginas de notas, así que el incidente y su cronología siguen a la vista mientras escribes:

- **Escribe una nota privada…** — el editor de la página **Notas privadas**, que se abre desde la línea con ese texto: escribe la nota y luego **Añadir nota**.
- **Añadir nota pública** — el editor de la página **Notas públicas**, que se abre junto a esa línea o con **Publicar actualización** en la parte superior de la página: escribe la nota y luego **Publicar actualización**. Las plantillas, **Redactar con IA**, los adjuntos, **Notificar a los suscriptores de la página de estado** con a quién llegará, y **Vista previa** están todos ahí. La nota se publica ahora; para ponerle una fecha anterior, elige **Publicada ahora**.

El editor abierto siempre dice cuál de las dos estás escribiendo. **Privado** y **Público** convierten lo que escribiste en el otro tipo, salvo que ya hayas empezado una nota de ese tipo: entonces llevan a ese borrador y tu texto se queda donde estaba. A quien solo puede escribir un tipo se le ofrece ese. Para quien no puede escribir ninguno, **Publicar actualización** está bloqueado y nombra el permiso que falta. Después de publicar una nota, el editor se pliega y el feed la muestra.

La cabecera de la tarjeta también tiene un menú **Acciones** para que puedas actuar sin salir de la cronología:

- **Ejecutar runbook** — inicia un [runbook](/docs/runbooks/index) sobre este incidente.
- **Ejecutar política de guardia** — avisa a una o varias políticas bajo demanda. Cada política que elijas avisa a sus personas hasta que una de ellas responda o el incidente se resuelva, aunque alguien ya haya reconocido el incidente. En un incidente resuelto está desactivada, y las políticas archivadas, que no avisan a nadie, no se ofrecen. Activa **Avisarles como observadores** para mantener informadas a las personas de las políticas en su lugar: su respuesta solo dice que han visto el aviso, y el incidente no se reconoce.

Todo lo demás está tras el botón **⋯** junto a él, el mismo botón **Más opciones** que tiene la cabecera de tarjeta de una tabla, para que la cabecera muestre los menos botones posibles:

- **Más recientes primero** / **Más antiguos primero** — el orden en que se lee el feed. Una marca indica el que está en uso, y tu navegador recuerda la elección para el feed de cada incidente.
- **Filtrar por tipo de evento** — un diálogo que lista los tipos de evento del feed, cada uno con el icono que llevan sus elementos, y un cuadro de búsqueda cuando la lista es larga. Marca los que quieras mostrar y elige **Aplicar filtros**; sin nada marcado, se muestran todos los tipos de evento. Mientras el feed está filtrado, un recuadro encima dice cuántos tipos de evento muestra, con una etiqueta por cada uno, **Editar filtros** y **Limpiar filtros**. El filtro no se guarda: sal del incidente y su feed vuelve a mostrarlo todo.
- **Actualizar** — vuelve a cargar el feed.

> [!NOTE]
> **El feed es de solo anexado, y no es tu registro de auditoría.** La API permite crear y leer elementos del feed pero no modificarlos ni eliminarlos, así que nadie puede reescribir en silencio la historia de un incidente. Tampoco es permanente: en las instalaciones con facturación, se eliminan las filas del feed de más de tres años. Para un registro duradero de quién cambió qué, usa **Avanzado → Registros de auditoría** en el menú lateral del incidente.

## Qué registra el feed

Los elementos del feed los escriben el propio servicio de incidentes, ambos servicios de notas, la cronología de estados, los cambios de propietarios y de miembros, la vinculación y desvinculación de alertas, los motores de reglas, la ejecución de guardias, los ejecutores de investigación y de post mortem de la IA, y las tareas programadas de notificación. Los tipos de evento cubren:

- **El incidente en sí** — `IncidentCreated`, `IncidentUpdated`, `IncidentStateChanged`. Una entrada `IncidentUpdated` registra lo que cambió una edición: el título, la descripción, la causa raíz, las notas de remediación, las etiquetas, la gravedad, los monitores y el estado que se les puso, y las páginas de estado añadidas al alcance del incidente o quitadas de él. Tiene una línea por cada valor que cambió y ninguna para un valor guardado tal cual, así que guardar una tarjeta sin cambiar nada, o un cliente de la API o un flujo de trabajo que vuelve a escribir el incidente tal como está, no añade ninguna entrada. Un texto que se lee igual es el mismo (dejando aparte los saltos de línea y los espacios alrededor), y las etiquetas son las mismas si forman el mismo conjunto en cualquier orden; un valor que se borró se lee como eliminado, y quitar todas las etiquetas como «All labels removed.». Las entradas **Alert updated** de una alerta funcionan igual.
- **Notas e informes** — `PublicNote`, `PublicNoteApproval`, `PrivateNote`, `RootCause`, `RemediationNotes`, `PostmortemNote`. Un elemento `PostmortemNote` se escribe cuando cambia la nota del post mortem, no cada vez que se guarda el post mortem.
- **Personas** — `OwnerUserAdded`, `OwnerTeamAdded`, `OwnerUserRemoved`, `OwnerTeamRemoved`, `IncidentMemberAdded`, `IncidentMemberRemoved` y `ChannelMemberAdded`, que se muestra como **Miembro añadido al canal**, para alguien añadido al canal de Slack, Mattermost o Matrix del incidente desde su página. Consulta [Quién está en el canal de un registro](/docs/workspace-connections/slack#quién-está-en-el-canal-de-un-registro).
- **Alertas vinculadas** — `AlertLinked` y `AlertUnlinked`, que se muestran como **Alerta vinculada** y **Alerta desvinculada**.
- **Notificaciones** — `OwnerNotificationSent`, `SubscriberNotificationSent`, `OnCallPolicy`, `OnCallNotification`.
- **Automatización** — `LabelRuleExecuted`, `OwnerRuleExecuted`, `PrivacyRuleExecuted`, `OnCallRuleExecuted`, `AutoRemediation` y `EpisodeNotOpened`, que se muestra como **Episodio no abierto**, cuando una regla de agrupación coincidió con el incidente pero no pudo abrirle un episodio: la entrada dice por qué, y el incidente no está en ningún episodio hasta que lo añadas a uno.
- **Videollamadas** — `VideoCallStarted`, `VideoCallFailed`, `VideoCallTranscriptAdded`, `VideoCallTranscriptRemoved` y `VideoCallSummary`: una llamada iniciada para el incidente, con su enlace para unirse, el motivo por el que un proveedor no pudo iniciar una, la transcripción de una llamada, añadida por alguien, leída de su proveedor o eliminada, o lo que OneUptime AI leyó en ella, que también se publica en los canales del incidente. Consulta [Videollamadas](/docs/workspace-connections/video-calls).

Las entradas de guardia cuentan cómo fue cada aviso. La entrada de un aviso se escribe mientras se envían sus notificaciones, antes de que OneUptime sepa si llegan, y nombra los canales por los que están saliendo: «On-call policy Payments is paging Nitin Kumar via push notification and email at Level 1 of 3.» Una notificación que el «Cómo contactarme» de la persona envía más tarde, como una llamada diez minutos después, tiene una entrada propia («… is paging Nitin Kumar again via phone call …»), y también la tiene una que no se pudo enviar («… could not page Nitin Kumar via email …»). También la tiene una llamada que la persona no contestó, en cuanto Twilio informa de que sonó sin respuesta o encontró la línea ocupada: «Nitin Kumar did not answer the phone call from on-call policy Payments at Level 1 of 3.» Una llamada que contestó el buzón de voz también cuenta como no contestada, y su entrada dice si se dejó un mensaje: «… It went to voicemail, and a message was left.» Cada canal se nombra una vez por aviso, así que un push que se repite hasta que alguien responde no añade una línea cada minuto. Una respuesta nombra la notificación de la que vino: «Nitin Kumar acknowledged the page from on-call policy Payments at Level 1 of 3 via phone call.» Un aviso confirmado de otra manera, como en el propio OneUptime o en la app OneUptime On-Call, no nombra ningún canal. El feed nunca dice por qué no se pudo enviar una notificación, porque el motivo de un proveedor puede incluir un número de teléfono o una dirección de correo electrónico: los **Registros de notificación** del incidente y los propios **Registros de guardia** de la persona muestran el motivo.

Cada tipo tiene su propio icono, así que puedes recorrer un feed largo y distinguir los cambios de estado de la conversación. El análisis de causa raíz generado por IA se marca de forma distinta y se muestra en un modo de Markdown restringido. El elemento **Incidente creado**, el elemento que registra un título nuevo y los elementos de entrada o salida de un episodio muestran un título exactamente como se escribió: escapan `\`, `[`, `]`, `*`, `_`, `~`, los acentos graves y \< en él, así que un título no puede convertirse en una imagen, HTML sin procesar, una mención de Slack como \<!here\>, un enlace cuyo texto oculta adónde lleva, ni negrita, cursiva o código. Una dirección en un título se sigue mostrando como un enlace a esa misma dirección.

Cada elemento nombra a quien hizo el cambio: la persona, con su foto, o, para un cambio hecho con una clave de API del proyecto, como un incidente que Jira Automation crea mediante la API o una nota que publica un script, la clave, con el nombre que tenía entonces y marcada como **Clave de API**, igual que la nombra el registro de auditoría. Un cambio que hizo el propio OneUptime, mediante una regla o una tarea de notificación, no nombra a nadie. Su mensaje en los canales de Slack y Microsoft Teams del incidente empieza por la misma persona o la misma clave, nunca por la persona de la que trata el elemento; quien conectó allí su cuenta aparece con el nombre que ese espacio de trabajo le da. Cuando un flujo de trabajo o un monitor le da un rol a alguien, el elemento nombra el flujo de trabajo o el monitor, y quien se da un rol a sí mismo figura como quien lo asumió. El nombre de cada persona enlaza a su página en **Usuarios**.

Vincular una alerta también se registra en la alerta. Las alertas tienen su propio feed, donde el mismo cambio aparece como **Vinculada a incidente** (`LinkedToIncident`) o **Desvinculada de incidente** (`UnlinkedFromIncident`), nombrando el incidente. Solo las entradas **Alerta vinculada** y **Alerta desvinculada** del incidente se publican en Slack y Microsoft Teams, así que cada vínculo se anuncia una vez. Un incidente declarado a partir de alertas recibe una sola entrada **Alerta vinculada** que las lista todas en lugar de una por alerta, y el título de una alerta o un incidente privados se omite de la entrada del otro lado. Consulta [Alertas vinculadas](/docs/incidents/linked-alerts).

Los feeds respetan la privacidad de los incidentes: en los incidentes privados, las lecturas del feed se filtran igual que el incidente.

## Propietarios

Los propietarios son las personas y los equipos responsables de un incidente. Son el destino de las notificaciones de todo lo que le ocurre, y son la razón por la que un incidente no pasa desapercibido mientras todos suponen que otro se está ocupando.

Abre **Equipo → Propietarios** en el menú lateral del incidente. La tarjeta **Propietarios** muestra una insignia con el recuento y describe a los propietarios como las personas y los equipos responsables de este incidente a los que se notifican los cambios, con un recuento como «2 people · 1 team». Los propietarios se muestran como avatares superpuestos; al pasar el ratón por uno se ve el correo de la persona o se indica que la entrada es un **Equipo**. La **Vista general** del incidente también nombra a sus propietarios en la cabecera, primero los equipos: hasta tres, y después un enlace al resto en esta página. Mientras el incidente está abierto, **Añadir** debajo de ellos abre, en la misma cabecera, la lista que abre **Añadir propietario** en esta página: haz clic en una persona o un equipo para hacerlo propietario; la cabecera lo nombra al momento y la lista sigue abierta para el siguiente. Mientras un incidente abierto no tenga propietarios, **Añadir** ocupa su lugar y abre esa misma lista; uno resuelto muestra **Ninguno**.

- Haz clic en **Añadir propietario** para abrir un selector con un cuadro de búsqueda de personas o equipos.
- Haz clic en el control de quitar de un avatar para abrir la confirmación **Eliminar propietario**, y luego en **Eliminar**.
- Cuando aún no hay propietarios, la tarjeta lo dice y te invita a añadir a un compañero o a un equipo para que reciban notificaciones de los cambios.

Los usuarios propietarios y los equipos propietarios son registros distintos: añadir un equipo convierte a cada miembro de ese equipo en propietario a efectos de notificación sin listarlos uno por uno. Por la API son `/api/incident-owner-user` y `/api/incident-owner-team`.

Solo los equipos y los miembros de tu propio proyecto pueden ser propietarios. El selector solo los ofrece a ellos, y a los propietarios añadidos mediante la API, Terraform o un flujo de trabajo se les aplica lo mismo: un equipo de otro proyecto, o alguien que no es miembro del proyecto, se rechaza.

## Cómo se asignan los propietarios

Hay cinco caminos para llegar a la lista de propietarios:

- **Al declararlo** — la persona que declara un incidente pasa a ser propietaria, y **Propietarios**, en **Más campos** de **Declarar incidente**, añade más: cada equipo del que es miembro está a un clic, debajo del campo. Consulta [Quién será su propietario](/docs/incidents/declaring-incidents#quién-será-su-propietario).
- **Desde una plantilla de incidente** — las plantillas llevan un campo **Propietarios**: las personas y los equipos propietarios del incidente, a los que se notificará cuando se cree o se actualice, elegidos de la misma lista que **Añadir propietario**. Crear un incidente desde la plantilla los rellena, y se añaden antes de que se creen los canales de Slack y Microsoft Teams del incidente, así que una regla de notificación que pregunta quién es el propietario del incidente coincide con ellos, y una que invita a los propietarios del incidente a un canal nuevo también los invita a ellos. El panel, y el paso **Crear Incidente (individual)** de un flujo de trabajo con un **Plantilla de incidente** elegido, los añaden sin la notificación de «te han añadido»; un [formulario](/docs/forms/on-submit) con plantilla los notifica, y retiene la notificación **Incidente creado** del incidente hasta que se añaden. Consulta [Declarar un incidente](/docs/incidents/declaring-incidents).
- **Desde las reglas de propietario de incidentes** — las reglas que coinciden añaden propietarios automáticamente en el momento de la creación, y de nuevo cuando cambian la gravedad o las etiquetas del incidente.
- **En la creación por la API** — los usuarios y equipos propietarios que se pasan con la llamada de creación se añaden de la misma forma, antes de que se creen los canales, y sin la notificación de «te han añadido».
- **A mano** — el control **Añadir propietario** de la página **Propietarios**, en cualquier momento del incidente, o **Añadir** debajo de los propietarios en la cabecera de la **Vista general** mientras está abierto.

Añadir dos veces a la misma persona no tiene riesgo; los propietarios ya asignados no se duplican.

## Reglas de propietario de incidentes

Las **Reglas de propietario de incidentes** asignan automáticamente usuarios y equipos propietarios cuando se crean incidentes que coinciden: la capa de enrutamiento que hace que un incidente de base de datos llegue al equipo de base de datos sin que nadie lo piense. Las encontrarás en **Incidentes → Reglas → Reglas del propietario**, con el resto de la automatización de incidentes que se trata en [Configuración y automatización de incidentes](/docs/incidents/settings).

El formulario de la regla tiene dos pasos —**Coincidencia**, las condiciones que debe cumplir un incidente, y luego **Propietarios**, lo que añade la regla—:

- **Propietarios** — **Añadir propietario** abre una sola lista de personas y equipos; haz clic en cada uno para añadirlo, y quita una elección con la **×** de su etiqueta. Cuando la regla coincide, cada persona y equipo elegido se añade como propietario, y los propietarios ya asignados no se duplican.
- **Heredar propietarios**, plegado en **Propietarios** — asigna propietarios a partir de entidades relacionadas en lugar de nombrarlos. **Heredar propietarios de los monitores** convierte a cada propietario de los monitores del incidente en propietario del incidente, y **Heredar propietarios de los hosts**, **Heredar propietarios de los clústeres de Kubernetes**, **Heredar propietarios de los hosts de Docker**, **Heredar propietarios de los hosts de Podman** y **Heredar propietarios de los servicios** hacen lo mismo con esos recursos. Al final de la sección, **Equipo del creador** enumera equipos: si la persona que declara un incidente coincidente está en uno de ellos, ese equipo también pasa a ser propietario. Consulta [El equipo del creador](/docs/configuration/label-and-owner-rules#el-equipo-del-creador).

Una regla nueva tiene que añadir a alguien: elige al menos un propietario, activa un interruptor de **Heredar propietarios** o añade un equipo en **Equipo del creador**. La API y Terraform también rechazan una regla nueva que no añade a nadie. Su **Nombre** se rellena a partir de los propietarios que elijas —o, en una regla que solo hereda, a partir de sus interruptores (_Heredar propietarios de: monitores_)— hasta que escribas un nombre propio. Editar una regla nunca exige propietarios, así que una regla antigua que no añade nada todavía se puede renombrar o desactivar; la lista la marca con **No añade nada**. Consulta [Reglas de etiquetas y propietarios](/docs/configuration/label-and-owner-rules).

**Notificar a los propietarios**, en **Más campos**, controla si las personas se enteran. Déjalo activado para un enrutamiento real; desactívalo para añadir propietarios en silencio, útil cuando una regla es una comodidad de registro más que un aviso.

Cada ejecución de una regla se escribe en el feed del incidente, así que siempre puedes saber si a una persona la añadió una regla o un humano.

Las reglas se ejecutan cuando se declara un incidente, y de nuevo cada vez que cambian su gravedad o sus etiquetas mientras está abierto. Un incidente que se sube a una gravedad con la que coincide una regla, o que recibe una etiqueta con la que coincide alguna, recibe en ese momento los propietarios de esa regla, notificados como dice la regla, y su feed dice que la regla ahora coincide con él, y por qué: así un equipo se hace cargo de un incidente en cuanto resulta afectar a toda la organización. Los propietarios nunca se quitan cuando el incidente deja de coincidir.

## De qué se notifica a los propietarios

Cinco tareas notifican a los propietarios, y cada una se ejecuta una vez por minuto:

| Notificación                     | Cuándo                                                       | Asunto del correo                                              |
| -------------------------------- | ------------------------------------------------------------ | -------------------------------------------------------------- |
| **Incidente creado**             | Alrededor de un minuto después de declararse el incidente.   | `[New Incident {number}] - {title}`                            |
| **Se publicó una nota**          | Se publica una nota pública *o* privada.                     | `[Update Incident {number}] - {title}`                         |
| **Cambió el estado**             | El incidente pasa a otro estado.                             | `[{State} Incident {number}] - {title}`                        |
| **Te han añadido**               | Te añaden como propietario.                                  | `You have been added as the owner of Incident {number} - {title}` |
| **Sigue sin resolverse**         | Un recordatorio, según la hora del próximo recordatorio del incidente. | `[Reminder] Incident {number} is still {state} - {title}` |

Cada notificación sale por los canales que la persona activó en **Ajustes de usuario → Ajustes de notificaciones** —correo electrónico, SMS, llamada de voz, notificación push, WhatsApp, Telegram, Slack, Microsoft Teams, Mattermost o webhook—, que deciden qué se envía de verdad. Cada destinatario puede desactivar cada una por separado: los ajustes por usuario se formulan como enviarte las notificaciones de incidente creado, nota publicada, cambio de estado, propietario añadido, miembro asignado y recordatorio de incidente aún abierto. Quien solo quiera una llamada para los cambios de estado puede tener exactamente eso. Consulta [Estados y severidades de incidentes](/docs/incidents/states-and-severities) para saber qué significa un cambio de estado. Si OneUptime se detiene mientras envía una notificación, las personas a las que aún no había llegado la reciben cuando OneUptime vuelve, unos minutos tarde, y nadie la recibe dos veces.

**Los incidentes sin propietario no se quedan en silencio.** Si un incidente no tiene ningún propietario, las tareas de notificación recurren a los Propietarios del proyecto, para que no se pierda nada. La notificación **Incidente creado** espera primero a los propietarios del incidente: sale alrededor de un minuto después de declararse el incidente, a todos los propietarios que tenga para entonces, incluidos los que un script, un flujo de trabajo o la API añadan justo después de crearlo, y solo a los Propietarios del proyecto si sigue sin tener ninguno. A quien ya le haya llegado el aviso de guardia del incidente no se le vuelve a notificar. Si OneUptime se reinicia mientras se declara el incidente, la notificación sale igualmente, como mucho unos minutos más tarde.

**El feed dice después a quién se avisó.** En **Mostrar propietarios**, la entrada de la notificación nombra a los propietarios a los que llegó y a los que no, con el motivo, por ejemplo que la notificación está desactivada en sus ajustes. Si no llegó a nadie, la entrada lo dice. Una notificación desactivada por defecto, como la de una nota, no deja ninguna entrada mientras ningún propietario la haya activado. La tarjeta **A quién se avisó** de la **Vista general** dice por qué canal se avisó a cada uno y qué falló.

## Próximos pasos

:::cards
- [Configuración y automatización de incidentes](/docs/incidents/settings): Reglas de propietario, plantillas de notas y el resto de la automatización.
- [Suscriptores y anuncios](/docs/status-pages/subscribers): Adónde van a parar las notas públicas y quién las recibe.
- [Una página de estado por audiencia](/docs/status-pages/one-status-page-per-audience): A qué páginas de estado llegan las notas de un incidente.
- [Estados y severidades de incidentes](/docs/incidents/states-and-severities): La máquina de estados que alimenta la mitad del feed.
:::
