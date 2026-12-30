# Configuración y automatización de incidentes

La configuración de incidentes está en **Incidentes**, no en **Ajustes del proyecto**: los estados y las gravedades, las plantillas, los campos personalizados, los roles, las mediciones y la numeración, y las reglas que actúan sobre cada incidente nuevo. Esta página es la referencia de cada una de esas páginas, y de lo que se ejecuta por sí solo en el momento en que se declara un incidente.

:::cards
- [Plantillas de incidente](#plantillas-de-incidente): Declara el mismo tipo de incidente, rellenado, cada vez.
- [Campos personalizados](#campos-personalizados): Tus propios campos en cada incidente, que se piden al declararlo.
- [Mediciones](#mediciones): El tiempo hasta reconocer, resolver o mitigar, calculado para cada incidente.
- [Reglas](#reglas-que-se-ejecutan-al-crear-un-incidente): Propietarios, etiquetas, avisos y episodios, definidos automáticamente.
:::

## Dónde está la configuración de incidentes

Abre **Incidentes** desde el menú **Productos** de la barra superior y despliega **Ajustes** al final de su menú lateral. **Reglas** y **Ajustes** empiezan plegadas, así que despliégalas antes de que aparezcan las páginas de abajo. Todo aquí es propio del proyecto: las plantillas, los roles, los campos personalizados y las reglas pertenecen a un proyecto y se aplican a cada incidente declarado en él, en rutas que empiezan por `/dashboard/{projectId}/incidents/settings/`.

| Página                             | Qué haces allí                                                                                     |
| ---------------------------------- | -------------------------------------------------------------------------------------------------- |
| **Estados y gravedades** | Añade, renombra, cambia el color y reordena los estados y gravedades de incidente, y elige si los incidentes declarados manualmente empiezan reconocidos. |
| **Plantillas y notas** | Administra plantillas de incidente, plantillas de notas, aprobación de notas públicas, notificaciones a suscriptores y plantillas y estados de postmortem. |
| **Campos y flujo de trabajo** | Configura campos personalizados, roles de incidente, mediciones, comportamiento de alertas vinculadas y pertenencia a episodios. |
| **Numeración**                     | El texto delante de los números de incidente y de episodio, como `INC-` en `INC-42`, y el número que recibe el siguiente. |
| **Retención de datos**             | Cuánto tiempo se conservan los incidentes resueltos antes de eliminarse. Todos se conservan hasta que eliges una duración. |

Lo que OneUptime AI hace por su cuenta no se configura aquí: tiene una sección propia, **Incidentes → IA**, en rutas que empiezan por `/dashboard/{projectId}/incidents/ai/`. Su página **Ajustes** activa o desactiva la investigación de incidentes nuevos, su corrección automática (desactivada hasta que la actives) y los borradores de post mortem, y cada uno se guarda en cuanto lo cambias; las reglas de IA que acotan qué incidentes se investigan y se corrigen, y con qué repositorios de código y pull requests, las reglas de post mortem que eligen qué incidentes resueltos reciben un borrador y qué plantillas sigue, y los límites opcionales con los que trabaja la IA, están plegados en **Más ajustes**, y ninguno se aplica hasta que lo definas. **Hallazgos** y **Actividad** están al lado: lo que la IA aprendió de tus incidentes, y todo lo que hizo. Consulta [AI SRE](/docs/ai/ai-sre).

**Estado del incidente** y **Gravedad del incidente** se tratan a fondo en [Estados y severidades de incidentes](/docs/incidents/states-and-severities); el resto de esta página empieza en **Plantillas de incidente**. Los formularios que permiten a personas ajenas a tu equipo notificar incidentes son un producto propio: consulta [Formularios](/docs/forms/index). Las herramientas que abren incidentes por su cuenta, como [Huntress](/docs/integrations/huntress), se configuran como flujos de trabajo.

Despliega **Reglas** y tienes nueve páginas más: **Reglas de agrupación**, **Reglas de guardia**, **Reglas del propietario**, **Reglas de runbook**, **Reglas de privacidad**, **Reglas de etiquetas**, **Reglas de SLA**, **Reglas de recordatorio** y **Registros de auditoría**: quién creó, cambió o eliminó cualquiera de estas reglas, qué cambió y cuándo, incluidas las reglas eliminadas. Las reglas se tratan más abajo.

## Plantillas de incidente

Una plantilla de incidente es el esqueleto guardado de un incidente. En lugar de volver a escribir el mismo título, la misma lista de monitores y la misma política de guardia cada vez que el clúster de pagos se tambalea, lo guardas una vez y declaras a partir de él. En OneUptime Cloud, las plantillas de incidente requieren el plan **Growth** o superior.

:::steps
1. Ve a **Incidentes → Ajustes → Plantillas y notas → Plantillas de incidente** (`/dashboard/{projectId}/incidents/settings/templates`). La tarjeta se titula **Plantillas de incidente**.
2. Haz clic en **Crear Plantilla de incidente**. Pon nombre a la plantilla en **Información de la plantilla** y luego rellena en **Detalles del incidente** el incidente que declara: un **Título**, una **Gravedad del incidente** y una **Descripción**.
3. Pulsa **Siguiente** para recorrer los pasos opcionales —los recursos a los que afecta, sus campos personalizados y sus políticas de guardia—, rellenando lo que comparte cada incidente de este tipo.
4. Haz clic en **Crear Plantilla de incidente** en el último paso. A partir de ahora, **Crear desde plantilla** de la lista de incidentes ofrece la plantilla.
:::

Crearla te lleva por un asistente de cuatro pasos, con dos pasos más cuando tu proyecto tiene campos personalizados de incidente. Solo los dos primeros piden algo que tengas que responder: **Siguiente** recorre los pasos opcionales que vienen después, y **Crear Plantilla de incidente** está en el último paso.

- **Información de la plantilla** — **Nombre de la plantilla** y **Descripción de la plantilla**. Dan nombre a la plantilla en sí; nunca aparecen en el incidente.
- **Detalles del incidente** — **Título**, **Descripción** (Markdown) y **Gravedad del incidente**. En **Más campos**, cuya cabecera plegada nombra los tres y muestra cada uno que esté definido:
  - **Estado inicial del incidente** — el estado en el que empiezan los incidentes declarados desde la plantilla. Empieza vacío, como en el formulario de declaración, y sus opciones se listan en el orden de los estados. Si se deja vacío, como dice su texto de ejemplo, empiezan en el estado inicial habitual: el estado de creación del proyecto, en el que empieza cada incidente nuevo. Una plantilla guardada con un estado lo conserva.
  - **Propietarios** — las personas y los equipos propietarios de los incidentes declarados desde la plantilla. **Añadir propietario** abre una sola lista de ambos, la misma lista que la página **Propietarios** de un incidente; cada elección se muestra como una etiqueta que puedes quitar. Una plantilla existente los muestra en una tarjeta **Propietarios**.
  - **Etiquetas** — las etiquetas con las que empiezan los incidentes declarados desde la plantilla.
- **Recursos afectados** — como en el formulario de declaración: **Monitores**, luego **Cambiar el estado del monitor a**, luego **Otros recursos afectados** para los hosts, clústeres y servicios, con **Limitar a estas páginas de estado** en **Más campos**. Una plantilla siempre pregunta por **Cambiar el estado del monitor a**, haya monitores elegidos o no: también se aplica a los monitores elegidos cuando se declara un incidente desde la plantilla, donde el formulario de declaración lo muestra en cuanto se elige el primer monitor. La tarjeta **Recursos afectados** de una plantilla existente pregunta igual, y muestra el estado que elige la plantilla, o **Los monitores mantienen su estado.** cuando no elige ninguno. **Limitar a estas páginas de estado** limita los incidentes declarados desde la plantilla a algunas de las páginas de estado que listan sus monitores: una plantilla `Region East outage` puede llevar las páginas de la sede Este. Una plantilla existente lo muestra en una tarjeta **Alcance de páginas de estado**, con **Editar alcance de páginas de estado**. Consulta [Una página de estado por audiencia](/docs/status-pages/one-status-page-per-audience).
- **Campos personalizados** — solo cuando tu proyecto tiene campos personalizados de incidente: los valores con los que empiezan los incidentes declarados desde esta plantilla. Aquí se ofrece cada campo, no solo los que pide el paso **Detalles**, y ninguno es obligatorio. Una plantilla existente tiene una tarjeta **Campos personalizados** para cambiarlos.
- **Campos personalizados al crear** — también solo cuando tu proyecto tiene campos personalizados de incidente: cuáles pide el paso **Detalles** cuando se declara un incidente desde esta plantilla, y cuáles deben rellenarse. Una plantilla existente tiene una tarjeta **Campos personalizados al crear** para cambiarlos. Consulta [Campos personalizados al crear](#campos-personalizados-al-crear).
- **Guardia** — **Política de guardia**, las políticas que se ejecutan cuando se declara un incidente creado desde esta plantilla.

Algunas reglas rápidas:

- La lista de plantillas muestra solo **Nombre** y **Descripción**. Las filas no se pueden editar ni eliminar desde la lista: abre una plantilla (`/dashboard/{projectId}/incidents/settings/templates/{modelId}`) para cambiarla.
- Cualquiera que pueda editar una plantilla puede cambiar sus detalles y sus recursos afectados, **Estado inicial del incidente** y **Cambiar el estado del monitor a** incluidos: los Propietarios del proyecto, Administradores del proyecto y Miembros del proyecto, los Administradores de incidentes y Miembros de incidentes, y un rol con **Edit Incident Template**.
- Las plantillas admiten importación y exportación JSON, así que puedes mover una de un proyecto a otro.
- Sin plantillas, la lista dice **Todavía no hay plantillas de incidente** con **Crear Plantilla de incidente** justo debajo.
- Tampoco sin plantillas, **Crear desde plantilla** de la lista de incidentes abre un diálogo **No hay plantillas de incidente** que dice dónde se crean las plantillas, y su botón **Crear plantilla** abre **Incidentes → Ajustes → Plantillas y notas → Plantillas de incidente**.

### Cómo se aplica una plantilla

Hay dos caminos, y combinan los datos del mismo modo.

```mermaid title="Dos formas en que una plantilla llega a un incidente"
flowchart TB
    template["Plantilla de incidente"] --> dashboard["Panel: Crear desde plantilla"]
    template --> server["Servidor: un formulario o un paso de flujo de trabajo"]
    dashboard --> prefill["Rellena el formulario de declaración"]
    server --> merge["Rellena lo que la solicitud omitió"]
    prefill --> incident["Nuevo incidente"]
    merge --> incident
```

- **En el panel** — el botón **Crear desde plantilla** de la lista de incidentes abre un selector **Seleccionar plantilla de incidente**, y la página de declaración lee la plantilla del parámetro de consulta `incidentTemplateId` y luego rellena el formulario con la plantilla más sus equipos propietarios y sus usuarios propietarios. Su paso **Detalles** sigue los [campos personalizados al crear](#campos-personalizados-al-crear) de la plantilla. Los propietarios pasan a ser propietarios del incidente sin recibir notificación, antes de que se creen los canales de Slack y Microsoft Teams del incidente, así que una regla de notificación que pregunta quién es el propietario del incidente coincide con ellos, y una que invita a los propietarios del incidente a un canal nuevo también los invita a ellos.
- **En el servidor** — un [formulario](/docs/forms/on-submit#la-plantilla-de-incidente) que tiene una **Plantilla de incidente**, y el paso **Crear Incidente (individual)** de un flujo de trabajo con un ajuste **Plantilla de incidente** elegido, declaran el incidente desde la plantilla en el servidor. El paso lee la plantilla como Administrador del proyecto en el proyecto del flujo de trabajo, así que una plantilla de otro proyecto, o una que se eliminó, se rechaza, y en un plan que no incluye las plantillas de incidente el paso se rechaza indicando el plan que necesita. Los propietarios de la plantilla pasan a ser propietarios del incidente, como en el panel. Consulta [Declarar un incidente a partir de una plantilla](/docs/workflows/components#declarar-un-incidente-a-partir-de-una-plantilla).

Un incidente declarado en el servidor registra la plantilla en `createdIncidentTemplateId`. Solo OneUptime define esa columna, para un formulario o un paso de flujo de trabajo que nombra una plantilla: una clave de API o un usuario con sesión iniciada no pueden, y una solicitud que envía `createdIncidentTemplateId` se rechaza. Para declarar desde una plantilla por la API, léela de `/api/incident-templates` y envía sus valores en la solicitud.

> [!IMPORTANT]
> Lo importante es la regla de combinación: **una plantilla solo rellena un campo que dejaste sin definir**. El título, la descripción, la gravedad del incidente, el estado inicial del incidente, el estado de monitor detrás de **Cambiar el estado del monitor a**, los monitores, hosts, clústeres de Kubernetes, hosts de Docker, hosts de Podman, servicios, políticas de guardia, etiquetas y páginas de estado solo se copian de la plantilla cuando quien llama o el formulario no aportaron nada. Lo que defines explícitamente siempre gana, también un estado: un incidente que nombra su estado empieza en él y aun así toma todo lo demás de la plantilla, como en el panel. Los valores de los campos personalizados se combinan campo por campo: la plantilla rellena los campos con los que no se declaró el incidente, y un valor que defines —`0`, `false` y `null` incluidos— gana al de la plantilla.

### Campos personalizados al crear

La configuración del proyecto decide qué pide el paso **Detalles** cuando se declara un incidente: **Mostrar al crear** pide un campo, y **Obligatorio al crear** lo hace obligatorio. Una plantilla puede cambiar ambas cosas para los incidentes declarados desde ella. Su tarjeta **Campos personalizados al crear** —y el paso del asistente del mismo nombre— lista cada campo personalizado de incidente en su **Orden**, con un ajuste cada uno:

| Ajuste              | Cuando se declara un incidente desde esta plantilla                                                                                 |
| ------------------- | ----------------------------------------------------------------------------------------------------------------------------------- |
| **Predeterminado**  | El campo sigue su propio **Mostrar al crear** y **Obligatorio al crear**. La opción dice cuál, como **Predeterminado (obligatorio)**. |
| **Obligatorio**     | El paso **Detalles** pide el campo, y debe rellenarse. Un campo sí/no debe estar activado.                                          |
| **Opcional**        | El paso pide el campo, y puede quedarse vacío, aunque el proyecto lo exija.                                                         |
| **Oculto**          | El paso no pide el campo, aunque el proyecto lo muestre o lo exija. El propio valor de la plantilla para él sigue aplicándose.       |

En la tarjeta, un campo que la plantilla pone en **Obligatorio**, **Opcional** u **Oculto** también muestra, bajo su tipo, qué hace el proyecto con él: **Predeterminado del proyecto: obligatorio**, **Predeterminado del proyecto: opcional** o **Predeterminado del proyecto: no se muestra**. Lo ve cualquiera que pueda ver la plantilla.

Úsalo cuando los incidentes de una plantilla necesiten una respuesta que otros no necesitan —un nivel de cliente en una plantilla `Customer data exposure`, por ejemplo— o para dejar fuera de una plantilla en la que no encaja una pregunta que el proyecto hace en todas partes.

- **Indexados por la variable de plantilla.** Cada ajuste se guarda con la **Variable de plantilla** del campo, que nunca cambia, así que renombrar un campo conserva su ajuste. Un campo que se elimina y se vuelve a crear con el mismo nombre recupera su ajuste, a diferencia de las preguntas de un formulario, que nombran un campo por su ID, de modo que un campo eliminado y vuelto a crear no se pregunta hasta que se añade de nuevo.
- **Editar y Guardar los vuelven a leer.** **Editar** en la tarjeta vuelve a leer los campos y los ajustes de la plantilla, con un indicador de carga en el diálogo mientras tanto, y **Guardar** los lee una vez más y solo escribe los campos que cambiaste en él. Así se conserva un cambio que otro administrador hizo entretanto en otros campos —incluido un ajuste que dio a un campo creado mientras tu diálogo estaba abierto—, y un cambio que hiciste en un campo eliminado entretanto no se escribe. La tarjeta lista luego los campos tal como están. Si no se pueden leer cuando pulsas **Editar**, el diálogo dice por qué y ofrece **Volver a intentar** en lugar de **Guardar**; cuando pulsas **Guardar**, dice por qué, no guarda nada y conserva tus elecciones.
- **Solo el panel los aplica.** Como **Obligatorio al crear**, los ajustes dan forma al formulario **Declarar incidente** y a nada más. Los incidentes declarados por la API, por un flujo de trabajo, un monitor, Slack, Microsoft Teams o la IA no están sujetos a ellos, y los [formularios](/docs/forms/building) hacen sus propias preguntas. Consulta [Obligatorio al crear solo lo comprueba el panel](#obligatorio-al-crear-solo-lo-comprueba-el-panel).
- **Un campo copiado de un campo personalizado de monitor** sigue sin preguntarse una vez que el incidente tiene un monitor, diga lo que diga la plantilla.
- **Cualquiera que pueda editar plantillas de incidente puede cambiarlos**, Miembros del proyecto y Miembros de incidentes incluidos, incluso para un campo que un Administrador del proyecto hizo **Obligatorio al crear** para todo el proyecto. Los ajustes de todo el proyecto en sí necesitan un Propietario del proyecto, un Administrador del proyecto o el permiso **Edit Incident Custom Field**.
- **Viajan con la plantilla.** La exportación JSON de una plantilla los incluye, y en el proyecto al que la importas se aplican a los campos con la misma **Variable de plantilla**.

Por la API, son los `customFieldSettings` de la plantilla: un objeto indexado por la **Variable de plantilla** de cada campo, con `Required`, `Optional`, `Hidden` o `Default` para cada campo.

```json title="customFieldSettings"
{
  "customFieldSettings": {
    "impact": "Required",
    "affected_location": "Optional",
    "additional_information": "Hidden"
  }
}
```

Un campo que no aparece sigue sus propios ajustes, como con `Default`. Una solicitud se rechaza con un error `400` cuando una clave no es una **Variable de plantilla** válida —letras minúsculas, dígitos y guiones bajos— o un valor no es ninguno de los cuatro. Una clave que no coincide con ningún campo se conserva, y se ignora.

## Plantillas de notas

Las plantillas de notas dan a los respondedores texto preparado para las actualizaciones del incidente, para que una actualización de la página de estado a las tres de la madrugada no la escriba desde cero alguien medio dormido. En OneUptime Cloud, las plantillas de notas requieren el plan **Growth** o superior.

:::steps
1. Ve a **Incidentes → Ajustes → Plantillas y notas → Plantillas de notas** (`/dashboard/{projectId}/incidents/settings/note-templates`). La tarjeta se titula **Plantillas de notas públicas o privadas para incidentes**: una sola biblioteca sirve para ambos tipos de nota.
2. Haz clic en **Crear Plantilla de nota de incidente** y rellena su única página: **Nombre de la plantilla** y **Descripción de la plantilla**, ambos obligatorios, y luego la **Nota** en sí, en Markdown, obligatoria: el texto con el que empieza una nota cuando se elige la plantilla.
3. Guárdala. La plantilla se ofrece en **Plantillas** en ambas páginas de notas, y en **Seleccionar plantilla de nota** en los diálogos **Reconocer incidente** y **Resolver incidente**.
:::

Como con las plantillas de incidente, las filas se crean y se consultan en lugar de editarse en la propia lista; abre una plantilla para cambiarla.

**Variables.** Una plantilla de nota puede llevar variables que se rellenan con los valores del incidente cuando se elige la plantilla, así que el autor ve —y aún puede cambiar— el texto terminado antes de publicarlo:

| Variable                            | Se rellena con                                                     |
| ----------------------------------- | ------------------------------------------------------------------ |
| `{{incident.title}}`                | El título del incidente.                                           |
| `{{incident.number}}`               | Su número, por ejemplo `INC-42` o `#42`.                           |
| `{{incident.severity}}`             | Su gravedad.                                                       |
| `{{incident.state}}`                | Su estado actual.                                                  |
| `{{incident.startedAt}}`            | Cuándo se declaró, en la zona horaria del autor, con la zona indicada. |
| `{{incident.labels}}`               | Sus etiquetas, separadas por comas.                                |
| `{{incident.affectedStatusPages}}`  | Las páginas de estado en las que se muestra y a las que notifica, que el autor puede ver. |
| `{{incident.customFields.<key>}}`   | El valor de un campo personalizado, según la **Variable de plantilla** del campo, que el editor **Nota** lista en **Variables de plantilla** con el nombre del campo. |

Antes, los campos personalizados se escribían `{{customFields.<key>}}`; las plantillas que aún lo usan se rellenan igual. Una variable sin valor, o que no está en la lista, se queda exactamente como está escrita, para que el autor la rellene. Los valores se insertan como texto: el título de un incidente no puede convertirse en una imagen, HTML o un enlace cuyo texto oculta adónde lleva en la nota publicada, aunque una dirección que contenga sigue mostrándose como enlace a esa dirección. Un campo personalizado **Texto enriquecido (Markdown)** se inserta como el Markdown que es.

> [!IMPORTANT]
> Las variables de campos personalizados, de etiquetas y de páginas de estado rellenan los propios registros de tu equipo, cada campo personalizado esté o no marcado con **Incluir en las notificaciones a suscriptores**, y una sola biblioteca sirve también para las notas públicas, que se muestran en las páginas de estado del incidente y se envían por correo a sus suscriptores. Lee el texto rellenado antes de publicar una nota pública.

**Insertar una variable.** Nunca necesitas escribir el nombre de una variable. El editor **Nota** ofrece las variables de tres formas, y cada una inserta la variable donde está el cursor:

- **Variables de plantilla**, plegada bajo el editor: ábrela para ver cada variable con lo que la rellena —los campos personalizados de incidente del proyecto por su nombre— y haz clic en una.
- **Insertar variable**, al final de la barra de herramientas del editor: la misma lista, con un cuadro de búsqueda.
- Escribir `{{` en la nota abre la lista bajo el cursor. Sigue escribiendo para acotarla, elige con las flechas y pulsa Intro o Tab para insertar la variable; Escape cierra la lista.

La misma lista, el mismo botón y el mismo `{{` vienen con las demás plantillas que tienen variables: los recordatorios de nota de una regla de SLA, el título y la descripción del episodio de una regla de agrupación de incidentes o de alertas, la descripción de incidente y de alerta y las notas de remediación de una regla de monitor, las plantillas de una regla de tasa de consumo de un SLO y las plantillas personalizadas de notificación a suscriptores de una página de estado.

Las plantillas de notas aparecen donde de verdad las necesitas: los diálogos de confirmación **Reconocer incidente** y **Resolver incidente** ofrecen ambos **Seleccionar plantilla de nota** sobre el campo **Nota pública**, plegado en **Añadir una nota pública**. Consulta [Notas, responsables y actividad de incidentes](/docs/incidents/notes-owners-and-feed) para ver en qué se diferencian las notas públicas y las privadas.

## Aprobación de notas públicas

**Aprobación de notas públicas** hace que las notas públicas de los incidentes y de los episodios de incidente se aprueben antes de publicarse, para las actualizaciones que necesitan un segundo par de ojos antes de que las lean los clientes. Está desactivada en todos los proyectos hasta que la activas.

:::steps
1. Ve a **Incidentes → Ajustes → Plantillas y notas → Aprobación de notas públicas** (`/dashboard/{projectId}/incidents/settings/public-note-approval`).
2. En **Quién aprueba**, haz clic en **Añadir Paso de aprobación** y elige los **Aprobadores** del paso: personas, equipos o ambos, cualquiera de los cuales puede aprobar una nota para ese paso. Un **Nombre**, como Legal, es opcional: las notas que esperan al paso lo muestran.
3. Activa **Exigir aprobación antes de publicar las notas públicas**. Desde entonces, una nota pública nueva, igual que la edición de una publicada, espera hasta que se aprueba.
:::

La mayoría de los proyectos necesitan un solo paso. Añade otro cuando una nota necesite una segunda aprobación, por ejemplo de tu equipo legal después de tu responsable de soporte. Los pasos se aprueban en el orden de la lista, que reordenas arrastrándolos, y una nota se publica cuando el último la aprueba.

- **Cada paso nombra a alguien.** Un paso necesita al menos una persona o un equipo, y la aprobación no puede activarse hasta que un paso nombre a alguien.
- **El último paso se queda mientras la aprobación esté activada.** Para eliminarlo, desactiva antes la aprobación o añade otro paso.
- **Los cambios cuentan al instante.** Quién puede aprobar se lee cuando alguien decide, y las notas que ya esperan siguen tus cambios. Cuando añades, eliminas o reordenas pasos, o cambias a quién nombra un paso, a quien ahora puede aprobar una nota que espera y aún no fue preguntado por ella se le pregunta mediante sus ajustes de notificación, y lo mismo a quien se une a un equipo que nombra el paso al que espera una nota. A nadie se le pregunta dos veces por el mismo paso de una nota. Quien sale del paso, o de su equipo, ya no puede decidir sobre la nota, y su mensaje sobre ella en Slack, Microsoft Teams o Mattermost lo dice. Una nota conserva las aprobaciones que tiene.
- **Nadie aprueba su propia nota, ni dos pasos de una misma nota.** Quien envió una nota para aprobación no puede aprobarla ni rechazarla, y quien aprobó uno de sus pasos no puede aprobar otro.
- **Configuración antes de incorporar a los aprobadores.** Asigna el paso a un equipo dedicado (con permiso para leer incidentes y notas públicas): déjalo vacío para retener todas las notas públicas hasta que se unan los aprobadores, o añade al menos dos aprobadores temporales de respaldo y retíralos cuando se incorporen los definitivos. Mientras un paso no tenga miembros activos del proyecto (un equipo vacío, invitaciones pendientes o antiguos miembros), se marca con **Sin aprobadores activos aún**, y el interruptor, el editor y las notas en espera avisan de que las notas esperarán hasta que alguien se una.

Solo los Propietarios del proyecto y los Administradores del proyecto pueden cambiar estos ajustes, y todos los que leen las notas ven quién las aprueba. **Mantenimiento programado → Ajustes → Aprobación de notas públicas** es la misma página para los eventos de mantenimiento, con su propio interruptor y sus propios pasos. Lo que hace una nota mientras espera, y cómo deciden quienes aprueban, se explica en [Aprobación de notas públicas](/docs/incidents/notes-owners-and-feed#aprobación-de-notas-públicas).

## Notificaciones a suscriptores

Cuando alguien declara un incidente, **Notificar a suscriptores de la página de estado** empieza marcada, así que los suscriptores de la página de estado se enteran del incidente salvo que quien lo declara desmarque la casilla. Si tu equipo trabaja en un incidente antes de que nadie de fuera se entere, haz que la casilla empiece desmarcada: ve a **Incidentes → Ajustes → Plantillas y notas → Notificaciones a suscriptores** (`/dashboard/{projectId}/incidents/settings/subscriber-notifications`) y desactiva **Notificar a los suscriptores de la página de estado de forma predeterminada**. Está activado en todos los proyectos hasta que lo desactives, y se guarda en cuanto lo cambias. Solo los Propietarios del proyecto y los Administradores del proyecto pueden cambiarlo; para todos los demás, el interruptor está bloqueado y dice qué permiso necesita.

Mientras está desactivado, la casilla empieza desmarcada en **Declarar nuevo incidente**, tanto si el incidente se declara desde la lista de incidentes como desde una plantilla, una alerta o un monitor, y su descripción dice que está desmarcada de forma predeterminada en este proyecto. Los suscriptores solo se enteran si quien declara la marca. En el resumen, antes de enviar, su **No** tiene al lado **Cambiar a Sí**, que marca la casilla sin volver a **Recursos afectados**. No se ofrece para un incidente privado, que ninguna página de estado muestra. El interruptor solo cambia cómo empieza la casilla: el incidente guarda cómo quedó la casilla, y uno declarado sin notificar sigue en silencio, como explica [Declarar un incidente](/docs/incidents/declaring-incidents).

Los formularios de incidente de Slack y Microsoft Teams también preguntan: su casilla empieza como dice el interruptor, el incidente se declara como se deja, y el mensaje que lo confirma dice si se notificará a los suscriptores de la página de estado, nombrando las páginas de estado, o por qué no. Un incidente declarado pidiéndoselo a OneUptime AI sigue el interruptor: ahí nada pregunta por los suscriptores, así que mientras el interruptor está desactivado se declara sin notificarles, y puedes avisarles más tarde con una nota pública. Los incidentes creados de cualquier otra forma — por monitores, o con la API, Terraform o flujos de trabajo — conservan su propio `shouldStatusPageSubscribersBeNotifiedOnIncidentCreated`, que notifica a los suscriptores salvo que sea `false`. En la API, el interruptor es el campo `notifyStatusPageSubscribersOfNewIncidentsByDefault` del proyecto.

## Plantillas de post mortem

Una plantilla de post mortem es el esqueleto del informe que escribes después de un incidente —tus encabezados, tus indicaciones, tus preguntas de siempre—, para que cada revisión del proyecto siga la misma forma. En OneUptime Cloud, las plantillas de post mortem requieren el plan **Growth** o superior.

:::steps
1. Ve a **Incidentes → Ajustes → Plantillas y notas → Plantillas de post mortem** (`/dashboard/{projectId}/incidents/settings/postmortem-templates`). La tarjeta se titula **Plantillas de post mortem**.
2. Haz clic en **Crear Plantilla de post mortem de incidente** y rellena su única página: **Nombre de la plantilla** y **Descripción de la plantilla**, ambos obligatorios, y luego **Plantilla de análisis post mortem**, el cuerpo en sí, en Markdown, obligatorio.
3. Guárdala. La página **Post mortem** de cada incidente ofrece ahora **Aplicar plantilla**: en el menú **⋯** de la tarjeta **Post mortem**, y en **Empezar con**, debajo del post mortem, mientras está vacío.
:::

Una se aplica desde el incidente, no desde los ajustes. Abre un incidente, elige **Post mortem** en su menú lateral (`/dashboard/{projectId}/incidents/{incidentId}/postmortem`) y usa **Aplicar plantilla**. Se abre un diálogo **Aplicar plantilla de análisis post mortem** con un desplegable **Seleccionar plantilla**; un post mortem vacío recibe al instante la plantilla que elijas, para todos los que lo escriben, y la cambias como harías con tus propias palabras. Uno ya escrito pregunta primero, con **¿Reemplazar el post mortem?**, y guarda lo que decía en su historial de versiones, para que puedas restaurarlo. Los episodios de incidente también tienen una página **Post mortem** y usan la misma biblioteca de plantillas: allí, la plantilla se abre en el diálogo **Editar análisis post mortem**, para cambiarla antes de guardar. **Aplicar plantilla** solo se muestra cuando el proyecto tiene una plantilla de post mortem; si solo hay una, ya está elegida. Una plantilla solo cambia lo que dice el post mortem, así que si está en la página de estado, cuándo se publicó y sus adjuntos se quedan como estaban.

## Estados de post mortem

El post mortem de cada incidente está en uno de los estados de post mortem del proyecto, así que **Incidentes → Informes post mortem** puede mostrar qué post mortem siguen pendientes. Edítalos en **Incidentes → Ajustes → Plantillas y notas → Estados de post mortem** (`/dashboard/{projectId}/incidents/settings/postmortem-statuses`): un proyecto nuevo tiene **No iniciado**, **Borrador**, **Completado** y **No necesario**, y añades los tuyos, como **En revisión**, con **Crear Estado del post mortem**. En OneUptime Cloud, añadir o cambiar un estado requiere el plan **Growth** o superior.

**No iniciado**, **Borrador** y **Completado** son predefinidos: OneUptime mueve los post mortem a ellos a medida que se escriben y se publican, así que se pueden renombrar, pero no eliminar ni archivar. La posición de un estado decide si un post mortem en él sigue pendiente, y se muestra en **Cuenta como**. Consulta [Informes post mortem](/docs/incidents/postmortems#seguir-en-qué-punto-está-cada-post-mortem).

## Campos personalizados

Los campos personalizados te permiten llevar tus propios metadatos en cada incidente —un nombre de servicio interno, la referencia de un ticket de cambio, un nivel de cliente— y hacer las mismas preguntas cada vez que se declara un incidente, como su impacto y cuándo se espera resolverlo. En OneUptime Cloud, los campos personalizados requieren el plan **Growth** o superior.

:::steps
1. Ve a **Incidentes → Ajustes → Campos y flujo de trabajo → Campos personalizados** (`/dashboard/{projectId}/incidents/settings/custom-fields`). La página se titula **Campos personalizados de incidente** y lista los campos en su **Orden**, cada uno solo con su **Nombre del campo** y su **Tipo de campo**.
2. Haz clic en **Crear Campo personalizado de incidente** y rellena su **Nombre del campo**, su **Descripción del campo** y su **Tipo de campo**, y, para un tipo desplegable, sus opciones, justo debajo del tipo.
3. Para preguntar el campo siempre que se declare un incidente, abre **Más campos** y activa **Mostrar al crear**, y **Obligatorio al crear** si hay que responderlo.
4. Guárdalo y luego arrastra la fila por su asa hasta donde deba listarse el campo. **Editar** en la fila de un campo abre el resto de sus ajustes.
:::

Crear un campo pide su **Nombre del campo**, su **Descripción del campo** y su **Tipo de campo** en una sola página y, para un tipo desplegable, sus opciones, justo debajo del tipo. Los valores de un campo nuevo se escriben a mano. Todo lo demás está en **Más campos**, que empieza plegado tanto si creas un campo como si lo editas; plegado, su cabecera nombra lo que contiene y muestra lo que está definido. Para crear un campo que copie su valor de un campo personalizado de monitor, abre el menú **Más** (**⋯**) junto a **Crear Campo personalizado de incidente** y elige **Crear campo personalizado asignado**; consulta [Campos copiados de un monitor](#campos-copiados-de-un-monitor).

Cada definición tiene:

- **Nombre del campo** — obligatorio, de al menos dos caracteres. El texto de ejemplo sugiere un nombre tipo identificador como `internal-service`.
- **Descripción del campo** — opcional.
- **Tipo de campo** — obligatorio. Elige cómo se introducen los datos; los tipos se listan más abajo. Los tipos desplegables también necesitan sus opciones.
- **Opciones del menú desplegable** — los valores que aparecen en el desplegable, cada uno con un color opcional: el pequeño botón junto a una opción muestra su color y abre los mismos colores con nombre que cualquier otro campo de color, con **Sin color** primero y **Color personalizado** para un código exacto. Arrastra una opción por el asa del principio de su fila para cambiar dónde se lista. Las opciones se pueden añadir, renombrar y quitar cuando los incidentes ya tienen valores; consulta [Cambiar las opciones de un desplegable](#cambiar-las-opciones-de-un-desplegable).
- **Orden** — dónde aparece el campo entre los campos personalizados del incidente: en la página **Campos personalizados** del incidente, en el paso **Detalles** y en los mensajes a suscriptores. No hay ningún número que escribir: arrastra un campo por el asa del principio de su fila para subirlo o bajarlo, y un campo nuevo se añade al final. El arrastre se desactiva mientras un filtro o una búsqueda acotan la lista.
- **Mostrar al crear** — en **Más campos**. Pide el campo en el paso **Detalles** cuando se declara un incidente desde el panel (consulta [Declarar un incidente](/docs/incidents/declaring-incidents)). Una plantilla de incidente puede dar a cualquier campo un valor inicial, se muestre al crear o no, y puede pedir un campo u omitirlo para los incidentes declarados desde ella; consulta [Campos personalizados al crear](#campos-personalizados-al-crear). Los [formularios](/docs/forms/building#campos-personalizados) no lo siguen: un formulario solo pregunta los campos que se le han añadido.
- **Obligatorio al crear** — en **Más campos**, disponible en cuanto **Mostrar al crear** está activado. El paso **Detalles** no te deja declarar el incidente hasta que el campo está rellenado, y un campo **Booleano** debe estar activado. El panel es el único sitio donde se comprueba; consulta [Obligatorio al crear solo lo comprueba el panel](#obligatorio-al-crear-solo-lo-comprueba-el-panel).
- **Incluir en las notificaciones a suscriptores** — en **Más campos**. Envía el campo y su valor a los suscriptores de la página de estado con los mensajes del incidente: el correo, los mensajes de Slack y Microsoft Teams y los webhooks predeterminados, pero no los SMS. Los suscriptores suelen ser ajenos a tu equipo, así que actívalo solo para campos que se puedan compartir sin riesgo. Consulta [Suscriptores y anuncios](/docs/status-pages/subscribers#incidentes).
- **Variable de plantilla** — la clave con la que una plantilla llega al campo, `{{incident.customFields.<key>}}`, en las plantillas de notas y en las plantillas personalizadas de notificación a suscriptores. Se forma a partir del nombre del campo cuando se crea —letras minúsculas, dígitos y guiones bajos, así que `Expected Resolution` se convierte en `expected_resolution`, con `_2`, `_3` y así sucesivamente cuando otro campo ya tiene la clave— y no cambia cuando se renombra el campo. Nadie la define a mano: la API ignora un valor enviado para ella. Las plantillas escritas con el antiguo `{{customFields.<key>}}` siguen funcionando. Nunca necesitas buscarla: los editores que la insertan —la **Nota** de una plantilla de nota y las plantillas personalizadas de notificación a suscriptores de una página de estado para eventos de incidente— listan la variable de cada campo en **Variables de plantilla**, con el nombre del campo. El formulario **Editar** de un campo también la muestra, de solo lectura, al final de **Más campos**, con un botón que la copia.

**Orden**, **Mostrar al crear**, **Obligatorio al crear**, **Incluir en las notificaciones a suscriptores** y **Variable de plantilla** solo existen en los campos personalizados de incidente. Los campos personalizados de los monitores, las alertas, los eventos de mantenimiento y los demás recursos no los tienen.

Las definiciones viven en su propio modelo; los valores viven en el propio incidente, en la columna `customFields`. En un incidente concreto los rellenas desde **Campos personalizados** en el menú lateral del incidente (`/dashboard/{projectId}/incidents/{incidentId}/custom-fields`), donde los campos se listan en su **Orden**. Las plantillas de incidente guardan valores para los mismos campos en sus propios `customFields`.

**Una carencia que conviene conocer.** Las definiciones de campos personalizados de incidente son la única parte de la familia de incidentes sin disparadores de flujo de trabajo; consulta la sección de flujos de trabajo más abajo.

### Tipos de campo

| Tipo de campo                           | Se introduce como                                     | Útil para                                          |
| --------------------------------------- | ----------------------------------------------------- | -------------------------------------------------- |
| **Texto**                               | Una línea de texto                                    | La referencia de un ticket de cambio, un nombre de servicio interno |
| **Número**                              | Un número                                             | La duración estimada en minutos, los usuarios afectados |
| **Booleano**                            | Un interruptor sí/no                                  | Una confirmación, «de cara al cliente»             |
| **Desplegable (selección única)**       | Una opción de una lista                               | Impacto, región                                    |
| **Desplegable (selección múltiple)**    | Varias opciones de una lista                          | Sistemas afectados                                 |
| **Fecha**                               | Una fecha                                             | Una fecha de renovación de contrato                |
| **Fecha y hora**                        | Una fecha y una hora del día                          | Resolución prevista                                |
| **Texto largo**                         | Varias líneas de texto sin formato                    | Usuarios o sistemas afectados, información adicional |
| **Texto enriquecido (Markdown)**        | Texto con formato, en el editor de Markdown con su modo visual | Una solución temporal con enlaces y listas |
| **Archivo** | Un archivo, soltado sobre el campo o elegido | Una solicitud de cambio firmada, una captura de pantalla |
| **Varios archivos** | Hasta 10 archivos | Capturas de pantalla, registros y capturas de paquetes |

**Texto largo** y **Texto enriquecido (Markdown)** están disponibles para los campos personalizados de todos los recursos, no solo de los incidentes. Un valor de texto enriquecido se guarda como el Markdown en el que se escribió. No hay tipo de botones de opción ni de grupo de casillas: usa un **Desplegable (selección única)**, un **Desplegable (selección múltiple)** o un **Booleano**.

### Campos de archivo

Un campo **Archivo** guarda un archivo y un campo **Varios archivos**, hasta 10. En la página **Campos personalizados** del incidente, suelta archivos sobre el campo o haz clic en él para elegirlos: **Reemplazar** cambia el archivo de un campo **Archivo** y **Eliminar** quita un archivo. La página muestra cada archivo con su nombre y su tamaño, y un clic sobre él lo descarga. Los campos personalizados de cualquier otro recurso aceptan archivos de la misma manera.

| Qué | Límite |
| --- | --- |
| Un archivo | 10 MB |
| Un campo **Varios archivos** | 10 archivos, 50 MB en total |
| Tipos de archivo | Archivos PDF, Word, RTF, Excel, PowerPoint y OpenDocument, imágenes (PNG, JPEG, GIF, WebP, BMP, TIFF, AVIF y HEIC), texto plano, archivos Markdown, CSV y JSON, archivos ZIP y capturas de paquetes |

- **Comprobado por lo que contiene.** Un archivo debe contener lo que dice su tipo, así que una página web renombrada como `report.pdf` se rechaza. No se aceptan imágenes SVG, porque pueden llevar scripts.
- **Solo archivos de tu proyecto.** Un campo solo acepta archivos subidos en el propio proyecto del incidente.
- **Se descargan, nunca se abren en la página.** Solo quien puede ver el incidente y sus campos personalizados puede descargar sus archivos.
- **Nombrados, no enlazados, en todo lo demás.** La lista de incidentes y su exportación CSV, el feed, las plantillas de notas y los mensajes a suscriptores muestran un campo de archivo como los nombres de sus archivos. El filtro de la lista pregunta si el campo **Tiene archivos** o está **Sin archivos**. Slack y Microsoft Teams dejan los campos de archivo fuera de los campos personalizados que permiten editar: agrega los archivos en OneUptime.
- **Se eliminan cuando nada los conserva.** Un archivo que se quita o se reemplaza, y los archivos de un incidente eliminado, se eliminan, salvo que otra cosa, como otro incidente o una plantilla, todavía los conserve.
- **A través de la API y Terraform.** Sube el archivo con `POST /api/file` en el proyecto del incidente, enviando su `name`, su `fileType` y los bytes en base64 en `file`, y luego asigna al campo el `_id` que devuelve. El campo se lee como los archivos que guarda, cada uno con su `fileId`, `name`, `fileType` y `size`. En Terraform, escribe cada archivo como `{ fileId = oneuptime_file.contract.id }`, para que el plan coincida con lo que el campo devuelve.

### Obligatorio al crear solo lo comprueba el panel

**Obligatorio al crear** detiene el formulario **Declarar incidente**, y nada más. Los incidentes que abren un monitor, la API, Slack, Microsoft Teams o la IA no pueden rellenar un formulario, así que se crean con el campo vacío. Una vez que existe un incidente, cada campo sigue siendo opcional en su página **Campos personalizados**, así que a un respondedor que corrige un valor en plena interrupción nunca se le piden todos los demás. Tómalo como una indicación para quienes declaran incidentes, no como la promesa de que cada incidente tiene un valor.

Los [campos personalizados al crear](#campos-personalizados-al-crear) de una plantilla son iguales: dan forma al formulario **Declarar incidente** y a nada más. Los [formularios](/docs/forms/building#preguntas-obligatorias) son la excepción, porque el servidor comprueba las preguntas **Obligatorio** de un formulario cuando se envía.

### Campos copiados de un monitor

Un campo personalizado puede tomar su valor de un campo personalizado de los monitores del incidente en lugar de escribirse: una región o un nivel de cliente que tus monitores ya registran, por ejemplo. Para crear uno, abre el menú **Más** (**⋯**) junto a **Crear Campo personalizado de incidente** y elige **Crear campo personalizado asignado**. Pide tres cosas:

- **Campo del monitor** — el campo personalizado de monitor que copiar. Se ofrece cada uno, con su tipo bajo su nombre. El nuevo campo recibe ese tipo, y las opciones de un desplegable, así que ambos siempre coinciden.
- **Nombre del campo** — empieza con el nombre del campo del monitor, hasta que escribas otro.
- **Descripción del campo** — opcional.

El valor se rellena cuando se crea un incidente con un monitor, y se mantiene al día cuando cambia el valor del monitor. Cuando los monitores de un incidente tienen valores distintos, un campo de un solo valor se queda como está y un campo de selección múltiple recibe todos. Copiar nunca borra un valor: un incidente sin monitor conserva lo que se escribió en él, y borrar el valor del monitor deja en paz las copias. El paso **Detalles** no pregunta un campo copiado una vez que el incidente tiene un monitor.

Para copiar de un monitor el valor de un campo existente, cambiar qué campo de monitor copia, o volver a escribirlo a mano, abre **Editar** en la fila del campo y usa **Tomar el valor de** en **Más campos**. Los campos personalizados de alertas y de mantenimiento programado pueden copiar de sus monitores de la misma forma.

### Valores de campos personalizados por la API

En `POST /api/incident` y en las actualizaciones de un incidente, `customFields` es un objeto indexado por el **Nombre del campo** de cada campo:

```json title="customFields"
{
  "customFields": {
    "Impact": "Major",
    "Estimated Duration": 90,
    "Acknowledgement": true,
    "Expected Resolution": "2026-10-01T14:30:00.000Z"
  }
}
```

Una actualización sustituye los valores de todos los campos personalizados del incidente: cada campo que omite pierde su valor, y un archivo que solo tenía ese campo se elimina con él. Para cambiar un campo y conservar los demás, lee los `customFields` del incidente, cambia en ellos tu campo y envíalos todos.

Cuando un usuario o una clave de API crean o actualizan un incidente, cada valor que la solicitud define o cambia debe encajar en su campo, o la solicitud se rechaza con un error `400` que nombra el campo y el valor enviado:

| Tipo de campo                                                         | Acepta                                                         |
| --------------------------------------------------------------------- | -------------------------------------------------------------- |
| **Texto**, **Texto largo**, **Texto enriquecido (Markdown)**          | Texto. Un número, `true` o `false` se guarda tal como se envió. |
| **Número**                                                            | Un número, o un texto que lo sea, como `"42"`.                 |
| **Booleano**                                                          | `true` o `false`, o el texto `"true"` o `"false"`.             |
| **Fecha**, **Fecha y hora**                                           | Una fecha, preferiblemente como texto ISO 8601.                |
| **Desplegable (selección única)**                                     | Una de sus opciones.                                           |
| **Desplegable (selección múltiple)**                                  | Una lista de sus opciones, o una sola opción por sí sola.      |
| **Archivo** | El id de un archivo, o `{ "fileId": "<id>" }`, de un archivo subido en el proyecto del incidente. |
| **Varios archivos** | Una lista de ellos, hasta 10, o uno solo. |

Para un **Desplegable (selección múltiple)**, el rechazo nombra las 10 primeras entradas que no están entre sus opciones, y luego cuántas más hay.

Lo que no se comprueba, para que las integraciones existentes sigan funcionando:

- **Los valores que la solicitud deja como están.** La tarjeta **Campos personalizados** devuelve todos los valores cuando guardas uno de ellos, así que un valor guardado antes de que existieran estas comprobaciones, o una opción de desplegable quitada desde entonces, nunca te impide guardar los demás. Una selección múltiple conserva las entradas que ya tenía.
- **Las claves que no son el nombre de un campo personalizado de incidente**, como el `jiraIssueKey` que escribe la [integración con Jira](/docs/integrations/jira).
- **Los valores vacíos.** `null` o una cadena vacía borran un campo.
- **Los valores copiados de un campo personalizado de monitor**, y las escrituras que hace el propio OneUptime.
- **Obligatorio al crear.** La API nunca pide un campo.

Un incidente que un formulario o el paso **Crear Incidente (individual)** de un flujo de trabajo declara desde una plantilla (`createdIncidentTemplateId`) empieza con los valores de los campos personalizados de la plantilla, combinados campo por campo bajo los que envía (consulta [Cómo se aplica una plantilla](#cómo-se-aplica-una-plantilla)). Una clave de API no puede declarar desde una plantilla: una solicitud que envía `createdIncidentTemplateId` se rechaza.

### Renombrar un campo

Los valores se guardan con el nombre del campo, así que renombrar un campo tiene que moverlos. Cuando guardas un nuevo **Nombre del campo**, OneUptime mueve el valor del campo al nuevo nombre en cada incidente y cada plantilla de incidente del proyecto, y actualiza las vistas guardadas de la lista de incidentes que muestran el campo o filtran por él. El movimiento no inicia ningún flujo de trabajo **Al actualizar Incidente**, y no cambia la hora de última actualización de ningún incidente. La **Variable de plantilla** del campo se queda como estaba, así que las plantillas de notas, las plantillas personalizadas de notificación a suscriptores y las integraciones por webhook que la usan siguen funcionando. Los campos personalizados de todos los demás recursos se renombran igual, y un campo que copia un campo de monitor lo sigue copiando con su nuevo nombre.

Se rechazan dos renombrados: uno a un nombre que ya tiene otro campo personalizado de incidente (comparado sin distinguir mayúsculas), y una solicitud a la API que renombraría varios campos a la vez. Los flujos de trabajo y los clientes de la API que leen o escriben un valor con el nombre antiguo del campo tienen que cambiar al nuevo.

Tras un renombrado, el campo solo contiene sus propios valores. Eliminar un campo deja sus valores en los incidentes que los tenían, así que los incidentes aún pueden tener, con el nuevo nombre, valores de un campo que se eliminó; el renombrado los borra, en lugar de mostrarlos como respuestas de este campo o enviarlos a los suscriptores. Cada incidente y cada plantilla se mueven juntos: si el movimiento falla, ninguno cambia, el campo conserva su nombre antiguo y el guardado informa de un error, así que simplemente puedes volver a intentarlo. Un campo **creado** con el nombre de un campo eliminado es distinto: muestra los valores que dejó ese campo, y los envía a los suscriptores en cuanto se activa **Incluir en las notificaciones a suscriptores**.

Eliminar un campo deja las preguntas que lo piden en cada [formulario](/docs/forms/building#campos-personalizados) del proyecto, pero ya no se hacen: el constructor de formularios marca cada una para que la elimines. Un campo vuelto a crear con el mismo nombre es un campo nuevo, y no se pregunta en un formulario hasta que alguien lo añade allí. Las plantillas de incidente conservan su ajuste de **Campos personalizados al crear** para él.

### Cambiar las opciones de un desplegable

Las opciones de un campo **Desplegable (selección única)** o **Desplegable (selección múltiple)** se pueden cambiar en cualquier momento: abre **Editar** en la fila del campo. Un incidente guarda el texto de la opción que se le dio, así que lo que un cambio hace a los incidentes que tienen una opción depende del cambio:

| Lo que haces con una opción              | Lo que les pasa a los incidentes que la tienen                                                                     |
| ---------------------------------------- | ------------------------------------------------------------------------------------------------------------------ |
| **Añadir** una                           | Nada. Se ofrece a partir de ahora.                                                                                 |
| **Cambiar nombre** (cambiar su texto)    | Muestran el nuevo nombre. Bajo la opción, el formulario dice cuántos incidentes lo harán.                          |
| **Quitarla** (la papelera de al lado)    | La conservan, mostrada como _ya no es una opción_, salvo que elijas otra opción para ellos en **Ya no son opciones**. |
| **Arrastrarla** por su asa               | Nada. Solo cambia el orden en que se listan las opciones.                                                          |

Al abrirse, el formulario cuenta cuántos incidentes tienen cada valor. **Ya no son opciones** lista cada opción que quitas y que un incidente todavía tiene, y cada valor que tienen incidentes y que nunca fue una opción (uno escrito por la API, por ejemplo), cada uno con cuántos incidentes lo tienen. Para cada uno, consérvalo tal cual o elige la opción que deben tener esos incidentes en su lugar. **Deshacer** recupera una opción que quitaste por error.

Al guardar, una opción renombrada y un valor para el que eliges una opción se mueven: en cada incidente y cada plantilla de incidente del proyecto, en las vistas guardadas de la lista de incidentes que filtran por él, y en las respuestas que dan para el campo las [plantillas de formulario](/docs/forms/building). Una pregunta de un formulario que solo se muestra con esa opción se sigue mostrando con ella. Como con un campo renombrado, el movimiento no inicia ningún flujo de trabajo **Al actualizar Incidente** ni cambia la hora de última actualización de ningún incidente; si falla, no se mueve nada y el campo conserva sus opciones antiguas. Los flujos de trabajo, los clientes de la API y las configuraciones de Terraform que escriben una opción con su texto antiguo necesitan el texto nuevo.

Un incidente cuyo valor ya no ofrece su campo muestra el valor, marcado como _ya no es una opción_, en su página **Campos personalizados** y en la lista de incidentes. Editar sus otros campos lo conserva; elige otra opción para cambiarlo.

Los campos personalizados de todos los demás recursos funcionan igual: monitores, alertas, eventos de mantenimiento, páginas de estado, políticas de guardia, equipos, miembros de equipo y elementos del inventario. Renombrar una opción de un campo de monitor, o añadir una, hace lo mismo en los campos de incidente, de alerta y de mantenimiento programado que lo copian (consulta [Campos copiados de un monitor](#campos-copiados-de-un-monitor)), para que sigan ofreciendo cada valor que copian.

Por la API, envía la nueva lista como `dropdownOptions`, y los renombrados en `miscDataProps`:

```json
{
  "data": { "dropdownOptions": "Facility Alpha\nFacility B" },
  "miscDataProps": {
    "renamedDropdownOptions": [{ "from": "Facility A", "to": "Facility Alpha" }]
  }
}
```

Cada `to` debe ser una de las opciones del campo una vez guardado, y cada `from` solo se puede renombrar una vez. Sin `renamedDropdownOptions`, la lista cambia y cada valor guardado se queda como está, que es también lo que hace cambiar `dropdown_options` en Terraform.

### Terraform

Los ajustes están en el recurso `oneuptime_incident_custom_field` como `sort_order`, `show_on_create`, `is_required_on_create` e `include_in_subscriber_notifications`. `variable_key` es de solo lectura: la clave que OneUptime formó al crear el campo.

Omite `sort_order` y un campo nuevo va al final de la lista. Un número que das se conserva tal como lo escribiste, y ningún otro campo se mueve por él, aunque otro campo ya lo tenga: de los dos, se muestra primero el más antiguo.

## Mediciones

Una medición es el tiempo entre dos momentos de un incidente. El **tiempo hasta el reconocimiento** es el tiempo desde que se declara un incidente hasta que alguien lo reconoce; el **tiempo hasta la resolución** va desde que se declara hasta que se resuelve. Configuras una medición una vez, y OneUptime la calcula para cada incidente, incluidos los pasados, y la representa en un gráfico, para que veas si tu equipo va siendo más rápido.

Ve a **Incidentes → Ajustes → Campos y flujo de trabajo → Mediciones** (`/dashboard/{projectId}/incidents/settings/measurements`) y elige **Crear Medición de incidente**. Cada definición tiene un **nombre**, un **punto de inicio** y un **punto final**. Su **clave** permanente se forma a partir del nombre mientras lo escribes —«Time to Detect» da `time-to-detect`—, así que no hay nada que rellenar. Para elegir una clave propia, elige **Editar** junto a ella antes de crear la medición.

```mermaid title="Una medición es el tiempo entre dos momentos"
flowchart TB
    declared["Se declara el incidente"] -->|"Tiempo hasta el reconocimiento"| acknowledged["Se reconoce el incidente"]
    declared -->|"Tiempo hasta la resolución"| resolved["Se resuelve el incidente"]
    resolved -->|"Tiempo hasta el post mortem"| postmortem["Se publica el post mortem"]
```

Las alertas y los eventos de mantenimiento tienen la misma función, en **Alertas → Ajustes → Plantillas y campos → Mediciones** y **Mantenimiento programado → Ajustes → Mediciones**. Todo lo que sigue se aplica a los tres, cada uno con sus propios momentos.

### Mediciones listas para usar

El formulario se abre en **¿Qué quieres medir?**. Elige una de estas y se rellenan su nombre, su descripción y ambos momentos: **Siguiente** muestra los momentos, y la medición se crea desde ese último paso.

| Dónde                      | Medición                                         | Empieza cuando                                     | Termina cuando                         |
| -------------------------- | ------------------------------------------------ | -------------------------------------------------- | -------------------------------------- |
| Incidentes                 | **Tiempo hasta el reconocimiento**               | Se declara el incidente                            | Se reconoce el incidente               |
| Incidentes                 | **Tiempo hasta el reconocimiento tras el aviso** | Se avisa a alguien por primera vez                           | Se reconoce el incidente               |
| Incidentes                 | **Tiempo hasta la resolución**                   | Se declara el incidente                            | Se resuelve el incidente               |
| Incidentes                 | **Tiempo hasta el post mortem**                  | Se resuelve el incidente                           | Se publica el post mortem              |
| Alertas                    | **Tiempo hasta el reconocimiento**               | Se crea la alerta                                  | Se reconoce la alerta                  |
| Alertas                    | **Tiempo hasta el reconocimiento tras el aviso** | Se avisa a alguien por primera vez                           | Se reconoce la alerta                  |
| Alertas                    | **Tiempo hasta la resolución**                   | Se crea la alerta                                  | Se resuelve la alerta                  |
| Mantenimiento programado   | **Retraso del inicio**                           | El mantenimiento debe empezar según lo programado  | Empieza el mantenimiento               |
| Mantenimiento programado   | **Exceso de tiempo**                             | El mantenimiento debe terminar según lo programado | Termina el mantenimiento               |
| Mantenimiento programado   | **Duración del mantenimiento**                   | Empieza el mantenimiento                           | Termina el mantenimiento               |

Elige **Otra cosa** para elegir tú los dos momentos. Un nombre que hayas escrito se conserva cuando eliges una de estas.

### Elegir los dos momentos

El segundo paso, **Inicio y fin**, tiene **Empieza cuando** y **Termina cuando**. Cada uno lista, con palabras sencillas, los momentos en los que una medición puede empezar o terminar. Una medición nueva empieza cuando se declara el incidente, así que la mayoría de las veces solo eliges dónde termina.

| Momento                                         | Cuándo ocurre                                                                | Guardado en la API como                               |
| ----------------------------------------------- | ---------------------------------------------------------------------------- | ----------------------------------------------------- |
| **Se declara el incidente**                     | Cuándo empezó el incidente en OneUptime: cuando se creó, salvo que alguien fijara una hora anterior. | `Declared At` (`Timeline Start` es el mismo instante) |
| **Se avisa a alguien por primera vez**                    | Cuándo una política de guardia o un aviso directo notifica por primera vez a alguien sobre el incidente; consulta más abajo. | `First Paged At`                                      |
| **Se reconoce el incidente**                    | Cuándo llega a tu estado reconocido, o a cualquier estado posterior (también cuenta una resolución directa desde el inicio). | `State Role Entered`, rol `Acknowledged` |
| **Se resuelve el incidente**                    | Cuándo llega a tu estado resuelto.                                           | `State Role Entered`, rol `Resolved`                  |
| **Se publica el post mortem**                   | Cuándo se publica el post mortem del incidente.                              | `Postmortem Posted At`                                |
| **El incidente pasa a un estado que tú elijas** | Cualquiera de tus estados de incidente. El formulario pregunta entonces cuál. | `State Entered`, con el estado                       |
| **Empieza el impacto**                          | Cuándo se vieron afectados los clientes por primera vez; consulta más abajo. | `Impact Started At`                                   |
| **El incidente pasa a su primer estado**        | Cuándo llega al estado en el que empiezan los incidentes nuevos, como Identificado. | `State Role Entered`, rol `Created`            |
| **Se crea el incidente en OneUptime**           | Normalmente el mismo momento en que se declara.                              | `Created At`                                          |

Las alertas empiezan en **Se crea la alerta** y no tienen post mortem; el mantenimiento programado añade **El mantenimiento debe empezar según lo programado** y **El mantenimiento debe terminar según lo programado**, la ventana prevista, junto a **Empieza el mantenimiento**, **Termina el mantenimiento** y **Se completa el mantenimiento**.

Llegar a **reconocido** o **resuelto** sigue al estado que cumple ese papel, así que sigue funcionando si renombras o sustituyes el estado. **Un estado que tú elijas** queda ligado a ese único estado.

### Más campos

Unas pocas opciones que la mayoría de las mediciones nunca cambian están plegadas en **Más campos** al final del paso **Inicio y fin**, puestas en los valores predeterminados que también usa la API. Plegado, su cabecera las nombra y muestra las que se han cambiado.

- **Si el inicio ocurre más de una vez** y **Si el fin ocurre más de una vez** aparecen para un momento que llega a un estado. Un incidente reabierto puede volver a llegar al mismo estado. **Usar la primera vez** es el valor predeterminado y coincide con los tiempos de incidente integrados; **Usar la última vez** sigue a un incidente reabierto hasta su última pasada.
- **Mostrar duraciones en** es la unidad que usan los gráficos de la medición. **Automático** es el valor predeterminado: registra segundos, que los gráficos muestran como segundos, minutos, horas o días a medida que crecen los números. **Minutos**, **Horas** o **Días** mantienen un gráfico en una sola unidad. Cada punto se escribe en la unidad que elijas, y cambiarla reescribe los puntos de la medición en la nueva.
- **Resumen del gráfico** es cómo resume **Ver gráfico** muchos incidentes: **Promedio** por defecto, o **Mediana**, el percentil 90, 95 o 99, **La más larga** o **La más corta**.
- **Mostrar en las páginas de incidentes** pone la medición en la tarjeta **Mediciones** de la página de cada incidente (consulta más abajo). Está activado por defecto; desactívalo para una medición que solo quieras en un gráfico. Las alertas y el mantenimiento programado lo llaman **Mostrar en las páginas de alertas** y **Mostrar en las páginas de eventos de mantenimiento**.

Editar una medición añade un interruptor **Habilitado**: desactívalo para dejar de medir incidentes. Sus números desaparecen de los gráficos y de las páginas de los incidentes, también de los pasados, hasta que lo actives de nuevo.

### Qué informa una medición

| Estado             | Significado                                                                                |
| ------------------ | ------------------------------------------------------------------------------------------ |
| **Grabado**        | Ocurrieron ambos momentos. La duración está en el incidente y en el gráfico.               |
| **Pendiente**      | Un momento aún no ha ocurrido, pero todavía puede ocurrir: el incidente sigue abierto.     |
| **Not Applicable** | Un momento nunca puede ocurrir: el estado se saltó, o la hora nunca se registró.           |
| **Invalid**        | Ocurrieron ambos momentos, pero el fin es anterior al inicio. Tus horas registradas se contradicen. |

Solo los valores **Grabado** se convierten en puntos del gráfico. Un momento saltado no escribe nada en lugar de un cero, para que no pueda arrastrar un promedio hacia él.

**Invalid** es el estado que conviene vigilar. Es lo que dice una medición cuando la cronología a partir de la cual se calculó es errónea: por ejemplo, un fin 17 minutos antes de su inicio. Es deliberadamente más llamativo que un número de aspecto plausible que nadie cuestiona.

### En la página de cada incidente

La página de cada incidente muestra sus propias mediciones en una tarjeta **Mediciones**, justo debajo de **Detalles del incidente**, en el orden de la lista de esta página de ajustes. Cada una dice qué mide —**Declarado → Reconocido**— y qué muestra para este incidente:

| Muestra                                  | Cuándo                                                                                                                           |
| ---------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------- |
| Una duración, como **4 minutos**         | Ocurrieron ambos momentos (**Grabado**). Está en la unidad de la medición: **Automático** se lee como los demás tiempos de la página, **1 hora y 5 minutos**, y **Horas** se lee **1,5 horas**. |
| **En curso desde hace 12 minutos**       | El reloj ha empezado y el fin aún no ha ocurrido. Va contando mientras la página está abierta.                                   |
| **Aún no ha empezado**                   | El inicio aún no ha ocurrido, o es una hora todavía futura, como el inicio programado de un evento de mantenimiento.              |
| **No alcanzado**                         | El incidente está resuelto, y el momento que esperaba la medición nunca llegó: un incidente resuelto sin haberse reconocido, o sin que se avisara a nadie. |
| **No medido**                            | Un momento nunca puede ocurrir (**Not Applicable**), con el motivo, como un estado saltado.                                       |
| **Termina antes de empezar**             | Las horas registradas se contradicen (**Invalid**), con cuánto se separan.                                                        |
| **Aún no calculado**                     | OneUptime todavía no la ha calculado para este incidente, como justo después de crear la medición.                               |

Una medición cuyo inicio o fin cambias sigue mostrando su valor antiguo en cada incidente hasta que OneUptime la vuelve a calcular, igual que su gráfico. Justo después de un cambio de estado desde la cabecera del incidente, la tarjeta muestra los nuevos valores en cuanto OneUptime los ha calculado, normalmente al instante.

Las alertas y los eventos de mantenimiento tienen la misma tarjeta en sus páginas. Para un evento de mantenimiento, **No alcanzado** llega una vez terminado el evento: cuando está en el estado finalizado o en el completado, o en un estado propio situado después del estado finalizado. Sus momentos siguen las mismas posiciones: **Empieza el mantenimiento**, **Termina el mantenimiento** y **Se completa el mantenimiento** son los pasos a un estado en el que el evento está en curso, terminado o completado desde uno en el que no lo estaba; así, un evento completado directamente desde el estado en curso termina ahí, un evento que pasa del estado finalizado directamente a un estado propio situado después del estado completado se completa ahí, y pasar del estado completado a un estado así no vuelve a completar nada. Consulta [Eventos de mantenimiento](/docs/status-pages/subscribers#eventos-de-mantenimiento). La tarjeta se omite cuando ninguna medición habilitada tiene **Mostrar en las páginas de incidentes** activado, y para quien no puede leer mediciones.

### Inicio del impacto, y por qué está vacío

**Inicio del impacto** es un campo del incidente, y de la alerta. Está vacío por defecto y OneUptime nunca lo rellena. Lo registra un formulario de incidente que pregunta cuándo empezó el impacto (consulta [Formularios](/docs/forms/index)), o la API. Hasta que se registra, una medición que empieza o termina en **Empieza el impacto** no tiene número para ese incidente.

Esa es la idea. `Declared At` registra cuándo se enteró OneUptime, que para un incidente disparado por un monitor es cuando se procesaron los criterios, no cuando empezó el impacto. Si «Time to Detect» tomara por defecto como inicio la misma marca de tiempo que usa su fin, cada incidente informaría de cero y el gráfico diría «detectamos al instante». Un campo vacío y una medición **Not Applicable** dicen la verdad: nadie ha registrado cuándo empezó esto.

### Tiempo hasta el reconocimiento tras el aviso

La medición **Tiempo hasta el reconocimiento** cuenta desde que se declara el incidente, así que un incidente del que no se avisa a nadie hasta la mañana aparece como horas de espera que nadie de guardia vio. La medición **Tiempo hasta el reconocimiento tras el aviso** cuenta en cambio desde **Se avisa a alguien por primera vez**: la primera vez que una política de guardia o un aviso directo notificó a alguien sobre el incidente. Termina cuando se reconoce el incidente, con la misma regla que el tiempo hasta el reconocimiento.

OneUptime registra ese momento en el incidente, y en la alerta, como `First Paged At`, una sola vez, y nunca lo mueve. Solo cuenta un aviso que de verdad salió: en la **Cronología de ejecución** de una política de guardia o de un aviso directo, una persona cuyo aviso se envió, se reconoció o se escaló. Un paso que quedó en **Omitido** o terminó en **Error** no cuenta, como tampoco una política que empezó pero no avisó a nadie, por ejemplo una cuya programación no tenía a nadie de guardia. Los incidentes por los que se avisó a alguien antes de que existiera `First Paged At` obtienen el suyo de sus ejecuciones de guardia.

Un incidente por el que no se avisó a nadie no tiene valor: **Aún no ha empezado** mientras está abierto, y **No alcanzado** una vez resuelto. El gráfico se puede desglosar por gravedad, para que veas lo rápido que se responde a cada gravedad una vez que se avisa a alguien. La página del incidente también lo dice: bajo el estado que lo reconoció, la cabecera añade cuánto tiempo después del primer aviso fue, como **4 minutos después del aviso**. La métrica del tiempo hasta el reconocimiento y el MTTA de los resúmenes de Slack y Microsoft Teams siguen contando desde que se declaró el incidente.

### Corregir una marca de tiempo errónea

Cada medición se vuelve a calcular desde cero siempre que cambian los datos que tiene debajo: una entrada de la cronología de estados creada, editada o eliminada, `Impact Started At`, `Declared At` o `Postmortem Posted At` corregidos en el incidente, o el envío de su primer aviso. Nada se parchea de forma incremental, así que no hay ningún valor desfasado que reparar.

El campo **Comienza en** de una entrada de la cronología de estados es editable. Si un incidente se reconoció a las 09:12 pero la entrada dice 09:29, corrige la entrada y cada medición derivada de ella se mueve con ella. La entrada anterior termina entonces a la nueva hora, que debe quedar entre los comienzos de las entradas anterior y siguiente.

### Gráficos, API y Terraform

Elige **Ver gráfico** en una medición para abrir su gráfico en el explorador de métricas, para el último mes, resumido a su manera. Cada medición habilitada escribe una métrica llamada `oneuptime.incident.measurement.<key>`, que también puedes añadir a cualquier panel. Las alertas usan `oneuptime.alert.measurement.<key>` y el mantenimiento programado usa `oneuptime.scheduled-maintenance.measurement.<key>`. La columna **Clave** de la lista, oculta por defecto, muestra la clave de cada medición.

Las definiciones son recursos normales de la API, así que el proveedor de Terraform las gestiona como `oneuptime_incident_measurement`, `oneuptime_alert_measurement` y `oneuptime_scheduled_maintenance_measurement`. Los valores calculados son de solo lectura y aparecen como fuentes de datos. Si se omiten, las opciones de **Más campos** toman los mismos valores predeterminados que en el panel: `unit` es `seconds` (o `minutes`, `hours`, `days`), `aggregation_type` es `Avg` (o `P50`, `P90`, `P95`, `P99`, `Max`, `Min`), y `start_state_occurrence` y `end_state_occurrence` son `First` (o `Last`). `show_on_incident_view` (`show_on_alert_view`, `show_on_scheduled_maintenance_view`) es `true`.

La **clave** es permanente porque forma parte del nombre de la métrica: cambiarla dejaría huérfana la serie. Renombra la medición con libertad; la clave se queda.

Por la API y en Terraform, la clave también se puede omitir: se forma a partir del nombre, con `-2`, `-3` y así sucesivamente cuando otra medición del proyecto ya la tiene. Una clave que envíes se conserva tal como la escribiste. Debe tener letras minúsculas, números y guiones, empezar por una letra o un número, tener como máximo 50 caracteres, y ninguna otra medición del proyecto puede tenerla.

### Migrar desde otra plataforma de incidentes

Si vienes de una herramienta con definiciones declarativas de mediciones, se trasladan directamente:

| Su medición             | Configúrala aquí como                                                                               |
| ----------------------- | --------------------------------------------------------------------------------------------------- |
| Time to Detect          | **Otra cosa**: **Empieza el impacto** → **Se declara el incidente**                                 |
| Time to Acknowledge     | El **Tiempo hasta el reconocimiento** listo para usar                                               |
| Time to Mitigate        | **Otra cosa**: **Se declara el incidente** → **El incidente pasa a un estado que tú elijas**, un estado **Mitigado** que añades entre Reconocido y Resuelto |
| Time to Resolve         | El **Tiempo hasta la resolución** listo para usar                                                   |

Time to Mitigate necesita un estado que no existe por defecto. Añádelo en **Incidentes → Ajustes → Estados y gravedades → Estado del incidente**: un estado nuevo se añade justo por encima del estado resuelto, y puedes arrastrarlo a cualquier lugar entre los demás.

> [!NOTE]
> **Una cosa que conviene saber sobre el historial.** Una medición que creas hoy también se calcula para los incidentes pasados, en segundo plano: el valor en cada incidente y su punto en el gráfico. Cambiar dónde empieza o termina una medición, o su unidad, la vuelve a calcular para cada incidente. Para conservar los números antiguos, crea una medición nueva en su lugar.

## Roles de incidente

Los roles de incidente son los puestos con nombre a los que asignas personas durante una respuesta. Defínelos en **Incidentes → Ajustes → Campos y flujo de trabajo → Roles de incidente** (`/dashboard/{projectId}/incidents/settings/roles`). La tabla lista el nombre y la descripción de cada rol.

Un proyecto nuevo empieza con un rol, **Comandante de incidente**, la persona a cargo de la respuesta. OneUptime lo cubre por ti: cuando declaras un incidente desde el panel sin elegir a nadie para el rol, pasas a ser su Comandante de incidente, y un incidente que todavía no tiene ninguno recibe a la primera persona que cambia su estado, salvo que ya tenga otro rol en él. Comandante de incidente se puede renombrar, pero no eliminar, y siempre lo ocupa una sola persona. Su **Eliminar** está bloqueado, y dice por qué.

Añade los demás roles que usa tu equipo, como Respondedor, Responsable de comunicaciones o Escriba, con **Crear Rol de incidente**. El formulario es de una sola página: un nombre y una descripción, y luego **Más campos**, plegado, con **Permitir varios usuarios**, el icono del rol y su color. El color de un rol nuevo ya viene elegido, uno que todavía no usan los roles de la lista, y el icono es opcional, así que solo abres **Más campos** para cambiarlos. Un rol lo ocupa una sola persona por incidente salvo que actives **Permitir varios usuarios**. Mientras alguien lo ocupa, se rechaza a una segunda persona, también desde la API y en un flujo de trabajo, y se dice quién lo ocupa: pásalo con **Reasignar**. Los proyectos creados con versiones anteriores de OneUptime también empezaban con Responder, Communications Lead y Observer. Los conservan hasta que los elimines. En OneUptime Cloud, añadir o cambiar un rol requiere el plan **Growth** o superior.

Los roles son solo definiciones. Asignas personas a ellos en cada incidente: el asistente de declaración lo pregunta en su paso **Guardia y roles**, con un campo **Asignar roles del incidente**, y cada incidente tiene una página **Roles** en su menú lateral. Los criterios de un monitor y una regla de agrupación de incidentes pueden elegir personas para ellos de antemano. Cada uno de estos formularios pregunta con las mismas tarjetas, una por rol: un rol marcado como **Principal** es Comandante de incidente u otro rol principal, y un rol que admite una sola persona quita su selector en cuanto tiene una. En la tarjeta **Roles** de un incidente, un rol que admite varias personas ofrece **Añadir más**. **Reasignar** pasa un rol de la persona que lo tiene a otra en un solo paso y necesita permiso para cambiar los roles del incidente (**Edit Incident Member** en un rol personalizado); **Eliminar** quita a alguien de un rol y necesita **Delete Incident Member**. En un incidente al que tu permiso no llega, porque está limitado a algunas etiquetas o a los incidentes de los que eres propietario, están bloqueados y dicen por qué.

### Archivar un rol

Archive un rol que su equipo ya no usa desde el menú **⋯** de su fila, en lugar de eliminarlo. Quienes lo tienen en un incidente lo conservan, pero nadie puede volver a recibirlo: los selectores de roles lo omiten, o solo lo muestran con las personas que lo tienen, y la API lo rechaza. El rol principal, y cualquier rol que no se pueda eliminar, no se pueden archivar. Los roles archivados se listan aparte, en la sección plegada **Roles de incidente archivados**, donde **Desarchivar** devuelve uno.

## Prefijos de número

Cada incidente recibe un número de un contador propio del proyecto. Sin prefijo se muestra como `#42`; con uno, como `INC-42`. Si tu equipo dice «INC-42» en voz alta, haz que el producto también lo diga. Los proyectos nuevos empiezan con `INC-` para los incidentes e `IE-` para los episodios de incidente.

Ve a **Incidentes → Ajustes → Numeración** (`/dashboard/{projectId}/incidents/settings/numbering`). La tarjeta **Prefijo de número** tiene una fila para **Incidentes** y otra para **Episodios de incidente**. Cada una muestra su prefijo y un ejemplo del número que forma: `INC-`, y luego **Ejemplo:** `INC-42`. Un proyecto sin prefijo muestra **Sin prefijo** y `#42`.

:::steps
1. Haz clic en **Actualizar**. Se abre el diálogo **Editar prefijo de número**, con dos campos: **Prefijo de número de incidente** (texto de ejemplo `INC-`) y **Prefijo de número de episodio de incidente** (texto de ejemplo `IE-`).
2. Escribe el prefijo. Bajo cada campo, **Vista previa:** muestra el número mientras escribes, así que ves `OPS-42` antes de guardar `OPS-`. Deja un campo vacío para volver a `#`.
3. Haz clic en **Guardar cambios**. Los incidentes y episodios creados a partir de ahora reciben el nuevo prefijo.
:::

Un prefijo:

- tiene hasta 20 caracteres;
- usa letras (de cualquier alfabeto), dígitos y `-` `_` `.` `/` `:` `#`: sin espacios, y nada que Markdown, Slack o HTML leerían como formato;
- no termina en un dígito, que se juntaría con el número: `SEV1` convertiría el incidente 42 en `SEV142`.

El diálogo dice qué está mal antes de guardar, y la API rechaza los mismos prefijos. Los espacios alrededor de un prefijo se recortan.

**Qué cambia un prefijo nuevo.** Solo los incidentes y episodios creados después de guardar reciben el nuevo prefijo. Cada uno de los existentes conserva el número que recibió: el valor con prefijo se guarda en el incidente como `incidentNumberWithPrefix`, que es lo que usan la lista de incidentes, la cabecera del incidente, las notificaciones y los nombres de los canales de Slack y Microsoft Teams del incidente. El contador continúa: si el último incidente era `INC-41` y cambias a `OPS-`, el siguiente es `OPS-42`.

Los Propietarios del proyecto, los Administradores del proyecto y cualquiera con **Edit Project** pueden cambiar los prefijos. Los demás los ven con el botón **Actualizar** bloqueado.

Las alertas y los eventos de mantenimiento tienen la misma página: **Alertas → Ajustes → Numeración** para los números de alerta y de episodio de alerta (`ALT-` y `AE-` en los proyectos nuevos), y **Mantenimiento programado → Ajustes → Numeración** para los números de evento (`SM-`). En los tres, las antiguas direcciones de la página siguen funcionando y abren **Numeración**: **Más Ajustes** (`…/settings/more`) y **Prefijo de número** (`…/settings/number-prefix`).

## Próximos números

Cada incidente nuevo recibe el número siguiente al más alto usado hasta ahora, y cada episodio nuevo también: `INC-1`, `INC-2`, `INC-3` desde el primero de un proyecto. ¿Vienes de otra herramienta? Haz que los números de OneUptime empiecen después del último de esa herramienta, para que un número nunca designe dos incidentes distintos: un equipo cuyo último incidente en su herramienta anterior fue `INC-2345` fija el próximo número en `2346`, o en `10000` para distinguir de un vistazo sus incidentes de OneUptime.

La tarjeta **Próximo número**, bajo **Prefijo de número** en la misma página, tiene una fila para **Incidentes** y otra para **Episodios de incidente**. Cada una muestra el número que recibe el siguiente, con su prefijo, y luego **El más alto hasta ahora:** y el número más alto usado, o **Ninguno usado todavía**.

:::steps
1. Haz clic en **Actualizar** en la tarjeta **Próximo número**. Se abre el diálogo **Editar el próximo número**, con **Próximo número de incidente** y **Próximo número de episodio de incidente**, cada uno relleno con el número que viene después y diciendo qué debe superar.
2. Escribe el número que debe recibir el siguiente. Bajo cada campo, **Vista previa:** lo muestra con su prefijo, así que ves `INC-10000` antes de guardar `10000`.
3. Haz clic en **Guardar cambios**. El próximo incidente recibe ese número, y los siguientes cuentan desde ahí: `INC-10000`, `INC-10001`.
:::

Un próximo número:

- es un número entero de 1 a 1.000.000.000;
- debe ser mayor que el número más alto usado hasta ahora — los incidentes eliminados también cuentan —, para que un número nunca se use dos veces;
- se puede volver a bajar mientras ningún incidente lo haya usado: un error como `100000` en vez de `10000` se deshace guardando `10000`.

El diálogo dice qué está mal antes de guardar, y solo se guardan los números que cambiaste. El servidor comprueba las mismas reglas, y si un incidente tomó el número mientras el diálogo estaba abierto, lo dice y el diálogo muestra el nuevo número más alto.

**Qué cambia un próximo número nuevo.** Los incidentes y episodios existentes conservan su número. El servidor asigna cada número en un solo paso al crear el registro, así que los incidentes declarados en el mismo momento — por un monitor, un workflow y una persona — reciben cada uno su propio número, incluso mientras alguien cambia el próximo número. En la API y en Terraform, el próximo número es donde empiezan los números: `incidentNumbersStartAt` e `incidentEpisodeNumbersStartAt` del proyecto (`incident_numbers_start_at` e `incident_episode_numbers_start_at` en Terraform). Un valor igual o menor que el número más alto usado se rechaza, y el valor ya establecido, enviado de nuevo, se acepta, así que un apply de Terraform sigue funcionando cuando los incidentes ya lo han superado.

Los Propietarios del proyecto, los Administradores del proyecto y cualquiera con **Edit Project** pueden cambiar los próximos números, igual que los prefijos. Los demás los ven con el botón **Actualizar** bloqueado.

Las alertas y los eventos de mantenimiento tienen la misma tarjeta en sus páginas **Numeración**: **Próximo número de alerta** y **Próximo número de episodio de alerta**, y **Próximo número de mantenimiento programado**. [Importar desde otra herramienta](/docs/moving-to-oneuptime/incident-io) trae tu configuración, no tus incidentes pasados, así que deja los números como están: fija los próximos números antes de declarar el primer incidente en OneUptime.

## Interruptores de alertas vinculadas

Vincular alertas a un incidente nunca cambia su estado por sí solo. Tres interruptores del proyecto, en la tarjeta **Alertas vinculadas** de **Incidentes → Ajustes → Campos y flujo de trabajo → Alertas vinculadas** (`/dashboard/{projectId}/incidents/settings/linked-alerts`), mantienen el incidente y sus alertas vinculadas sincronizados: los dos primeros permiten que el incidente arrastre consigo sus alertas vinculadas, y el tercero permite que las alertas resuelvan el incidente:

- **Reconocer las alertas vinculadas cuando se reconoce el incidente** — reconocer el incidente reconoce cada alerta vinculada que aún no está reconocida, lo que detiene los escalados de guardia de esas alertas.
- **Resolver las alertas vinculadas cuando se resuelve el incidente** — resolver el incidente resuelve cada alerta vinculada que aún no está resuelta, salvo una alerta que siga vinculada a otro incidente que no está resuelto.
- **Resolver incidente cuando todas las alertas vinculadas estén resueltas** — resolver la última alerta sin resolver vinculada a un incidente abierto resuelve también el incidente. Una alerta vinculada a varios incidentes resuelve cada uno cuyas demás alertas vinculadas ya están resueltas.

Los dos primeros están activados en los proyectos nuevos; un proyecto creado antes de que estuvieran activados por defecto conserva el ajuste que tenía. El tercero está desactivado hasta que lo actives, ya que resolver un incidente puede actualizar sus páginas de estado y notificar a sus suscriptores. Cada uno es un interruptor que se guarda en cuanto lo cambias. Solo los Propietarios del proyecto y los Administradores del proyecto pueden cambiarlos; para todos los demás, los interruptores están bloqueados y dicen qué permiso necesitan. Los estados se comparan por su orden, así que cuentan los estados personalizados; las alertas nunca retroceden, reabrir un incidente no reabre sus alertas, y una alerta vinculada a un incidente que ya está reconocido o resuelto se iguala al vincularse. Activar uno de los dos primeros entrega los estados de las alertas vinculadas al incidente: quien puede cambiar el estado de un incidente, o vincular una alerta a un incidente que ya está reconocido o resuelto, también mueve las alertas, sin necesitar permiso para editar alertas. Activar el tercero entrega la resolución del incidente a sus alertas: quien resuelve la última de ellas resuelve el incidente, sin necesitar permiso para cambiarlo. [Alertas vinculadas](/docs/incidents/linked-alerts) tiene todas las reglas, incluido por qué resolver una alerta cuyo monitor sigue fallando hace que el monitor dispare una nueva.

## Pertenencia a episodios

Un incidente puede estar en varios episodios a la vez. **Incidentes → Ajustes → Campos y flujo de trabajo → Pertenencia a episodios** (`/dashboard/{projectId}/incidents/settings/episode-membership`) tiene un solo interruptor, **Un incidente solo puede estar en un episodio**: mientras está activado, un incidente que está en un episodio no se añade a ningún otro, ni desde el panel ni con la API, un flujo de trabajo o una regla de agrupación, hasta que se quita de ese episodio. Está desactivado hasta que lo actives, y se guarda en cuanto lo cambias. Solo los Propietarios del proyecto y los Administradores del proyecto pueden cambiarlo; para todos los demás, el interruptor está bloqueado y dice qué permiso necesita. Activarlo no saca ningún incidente de un episodio. [Un solo episodio por incidente](/docs/incidents/episodes#un-solo-episodio-por-incidente) explica qué hace cada forma de añadir mientras está activado.

## Política de guardia

Seleccionar una política de guardia al declarar un incidente es opcional de forma predeterminada. **Incidentes → Ajustes → Campos y flujo de trabajo → Política de guardia** (`/dashboard/{projectId}/incidents/settings/on-call-policy`) tiene un interruptor, **Exigir una política de guardia al declarar un incidente**: mientras está activado, cualquiera que declare un incidente abierto a mano — en el panel, Slack o Microsoft Teams — debe elegir al menos una política de guardia o usar una plantilla de incidente que ya incluya una. Está desactivado hasta que lo actives y se guarda al instante. Solo los Propietarios del proyecto y los Administradores del proyecto pueden cambiarlo; para los demás aparece bloqueado e indica el permiso necesario. Activarlo requiere al menos una política de guardia activa en el proyecto, y mientras está activado no se puede eliminar ni archivar la última política activa. Registrar un incidente que ya comienza reconocido o resuelto mantiene la política de guardia opcional, y los incidentes creados por monitores, reglas, flujos de trabajo, formularios o la API no se ven afectados. Mientras está activado, **Iniciar como reconocidos los incidentes declarados manualmente** no tiene efecto porque todo incidente abierto declarado a mano avisa a una política de guardia. En la API, el interruptor es el campo `requireOnCallPolicyWhenDeclaringIncident` del proyecto.

## Retención de datos

Los incidentes resueltos se quedan hasta que alguien los elimina, cada uno con su cronología de estados, sus notas, su feed y sus registros de notificación, así que la base de datos de un proyecto activo no deja de crecer. **Incidentes → Ajustes → Retención de datos** (`/dashboard/{projectId}/incidents/settings/data-retention`) los elimina cuando llevan resueltos el tiempo suficiente. Su tarjeta **Incidentes resueltos** pregunta **Eliminar después de**: **Nunca**, con lo que empieza cada proyecto, o una duración de 30 días a 3 años. Se guarda en cuanto eliges, y una duración que elimina más que antes pide confirmación primero, con **Eliminar incidentes antiguos**. La pregunta dice cuántos incidentes se van ahora, como **Esto elimina ahora 4.512 incidentes.** o **Aún no hay nada lo bastante antiguo para eliminar.**; por encima de 10.000, dice que el cambio elimina más que eso.

Cada hora, cada incidente resuelto desde hace más tiempo se elimina con todo lo que tiene: su cronología de estados, notas, feed, propietarios, registros de notificación y ejecuciones de guardia, y los archivos adjuntos a sus notas y a su post mortem. Un archivo se queda mientras otra cosa lo siga usando, como una nota de otro incidente. Si eliminas tú mismo un incidente, esos archivos se van con él de la misma manera. La duración se cuenta desde el último cambio de estado del incidente, así que uno que estuvo abierto un año y se resolvió la semana pasada se queda toda la duración. Un episodio se elimina cuando lleva resuelto el mismo tiempo y no le queda ninguno de sus incidentes. Las páginas de estado dejan de mostrar los incidentes eliminados, nada de lo eliminado se puede recuperar y los números de incidente nunca se vuelven a asignar. Un proyecto con años de incidentes resueltos se pone al día en unas pocas ejecuciones horarias.

Sin importar cuánto hace que se resolvió, un incidente se queda:

- mientras no esté resuelto;
- mientras **Conservar los incidentes con un post mortem completado** esté activado y su post mortem esté en uno de los **Estados de post mortem que conservan un incidente**: **Completado**, salvo que elijas otros. Añade tus propios estados que indiquen que un post mortem está escrito, como un estado **Publicado**; **No necesario** no conserva nada salvo que lo añadas. Ese interruptor está en la misma tarjeta, viene activado y pide confirmación antes de desactivarse, igual que al quitar un estado. Mientras está activado, también se queda un episodio con un post mortem escrito;
- mientras esté en un episodio que sigue abierto, o que se resolvió hace menos tiempo que la duración elegida.

Solo los Propietarios del proyecto y los Administradores del proyecto pueden cambiar estos ajustes. En la API son `incidentRetentionInDays` del proyecto, `0` para **Nunca**, `keepIncidentsWithCompletedPostmortem` y `keepIncidentsInPostmortemStatusIds`, los ids de los estados de post mortem que conservan un incidente, vacío para el estado **Completado**. Las alertas tienen su propio ajuste: consulta [Reglas y ajustes de alertas](/docs/alerts/settings#retención-de-datos).

### Un límite para todo el servidor

En un servidor autoalojado, un administrador maestro puede someter todos los proyectos a un límite en **Panel de administración → Ajustes → Servidor → Retención de datos**. Sus tarjetas **Incidentes resueltos** y **Alertas resueltas** preguntan cada una **Conservar como máximo**, el tiempo más largo que cualquier proyecto los conserva, incluidos los proyectos en **Nunca**, y **Los proyectos nuevos eliminan después de**, con lo que empieza un proyecto nuevo. Empiezan en **Sin límite** y **Nunca**, así que nada cambia hasta que un administrador maestro elige una duración, y fijar un límite dice primero a cuántos proyectos alcanza. Con un límite, **Eliminar después de** muestra en un proyecto la duración durante la que de verdad conserva los incidentes, con **Nunca** y las duraciones más largas bloqueadas y una línea como **Tu servidor conserva los incidentes resueltos durante 1 año como máximo.** El ajuste propio del proyecto se guarda, así que quitar el límite se lo devuelve. Mientras un proyecto conserve los incidentes con un post mortem completado, estos se quedan también con el límite.

> [!NOTE]
> En una instalación autoalojada, PostgreSQL reutiliza el espacio que dejan las filas eliminadas, pero no lo devuelve al disco. Para reducir la base de datos tras una primera purga grande, ejecuta `VACUUM FULL` en las tablas más grandes durante una ventana de mantenimiento, ya que bloquea cada tabla mientras la reescribe, o usa `pg_repack`, que no la bloquea.

## Reglas que se ejecutan al crear un incidente

**Incidentes → Reglas** contiene ocho motores de reglas, e **Incidentes → IA → Ajustes** uno más, en **Más ajustes**: **Reglas de IA**. Todas hacen el mismo trabajo —mirar un incidente en el momento en que se crea, y actuar si coincide—, pero se diferencian en lo que hacen y en cómo se resuelven varias reglas que coinciden. Una segunda tabla en **Más ajustes**, **Reglas de post mortem**, mira en cambio un incidente cuando se resuelve: para qué incidentes resueltos OneUptime AI redacta un post mortem, y qué plantillas puede seguir el borrador. Consulta [Informes post mortem](/docs/incidents/postmortems#elegir-qué-incidentes-reciben-un-borrador-y-su-plantilla).

```mermaid title="Las reglas por las que pasa un incidente nuevo, en orden"
flowchart TB
    created["Incidente creado"] --> privacy["Reglas de privacidad: privado o no"]
    privacy --> owner["Reglas del propietario: añadir propietarios"]
    owner --> label["Reglas de etiquetas: añadir etiquetas"]
    label --> oncall["Reglas de guardia: añadir políticas"]
    oncall --> runbook["Reglas de runbook: iniciar runbooks"]
    runbook --> execute["Se ejecutan las políticas de guardia"]
```

Las reglas de agrupación, de SLA, de recordatorio y de IA también actúan sobre el nuevo incidente, cada una por su cuenta: consulta cada regla más abajo.

- **Reglas de agrupación** — agrupan incidentes relacionados en episodios. Las reglas se evalúan de arriba abajo en la lista; arrastra una regla para cambiar su posición. Se tratan en detalle más abajo.
- **Reglas de guardia** — ejecutan políticas de guardia para los incidentes que coinciden. Se tratan en detalle más abajo.
- **Reglas del propietario** — asignan propietarios automáticamente.
- **Reglas de runbook** — inician un [runbook](/docs/runbooks/index) cuando un incidente coincide.
- **Reglas de IA**, en **IA** → **Ajustes** — qué incidentes nuevos investiga OneUptime AI y, mientras **Corregir automáticamente los incidentes nuevos** está activado, cuáles corrige, y cómo: preguntando antes de corregir o no, y los runbooks que OneUptime AI puede ejecutar. Sin ninguna regla, se investiga cada incidente nuevo, y se corrige mientras la corrección está activada. Una regla también puede hacer esperar a OneUptime AI e investigar solo los incidentes que sigan abiertos tras esos minutos. Si hay una investigación de IA en cola para el incidente, la corrección empieza cuando termina, con su análisis en la mano. Consulta [AI SRE](/docs/ai/ai-sre).
- **Reglas de privacidad** — deciden si un incidente que coincide es privado.
- **Reglas de etiquetas** — aplican etiquetas automáticamente.
- **Reglas de SLA** — siguen los tiempos de respuesta y de resolución. Las reglas se evalúan de arriba abajo en la lista; arrastra una regla para cambiar su posición.
- **Reglas de recordatorio** — recuerdan periódicamente a los propietarios del incidente mientras sigue abierto. Las reglas se evalúan de arriba abajo en la lista y gana la primera que coincide; arrastra una regla para cambiar su posición. La regla de un incidente se vuelve a emparejar, y la espera hasta su próximo recordatorio vuelve a empezar, cuando cambian su gravedad o sus etiquetas o cuando se cambia su interruptor **Enviar recordatorios**. Guardar la gravedad y las etiquetas que ya tiene —cada guardado de la tarjeta **Detalles del incidente** las envía— deja su próximo recordatorio donde estaba. Las alertas funcionan igual.

> [!IMPORTANT]
> **La semántica del orden no es uniforme.** Las reglas de agrupación, las reglas de SLA y las reglas de recordatorio se evalúan en orden, y sus listas se ordenan arrastrando: una regla nueva se añade al final. Las reglas de guardia no: se activa cada regla que coincide. No supongas que un mismo modelo se aplica a las nueve.

Las páginas **Reglas de guardia**, **Reglas del propietario**, **Reglas de etiquetas** y **Reglas de privacidad** tienen pestañas: una pestaña **Reglas de incidentes** y una pestaña **Reglas de episodios**, cada una con su propia tabla. Configura la pestaña **Reglas de incidentes** salvo que te refieras específicamente a los episodios. **Reglas de agrupación**, **Reglas de runbook**, **Reglas de IA**, **Reglas de SLA** y **Reglas de recordatorio** son tablas únicas.

Las reglas de propietario, de etiquetas y de privacidad solo actúan sobre los incidentes y episodios creados después de que exista la regla. Para aplicar una de ellas a incidentes que ya existen, usa **Ejecutar ahora** en la fila de la regla, en su propia página o desde las acciones masivas de la tabla; consulta [Ejecutar reglas sobre recursos existentes](/docs/configuration/run-rules-now). Las reglas de guardia, de runbook, de IA, de agrupación, de SLA y de recordatorio no se pueden ejecutar sobre incidentes existentes.

**Una regla nueva empieza activada.** Crear una regla no pregunta si debe estar habilitada: empieza habilitada, exactamente igual que una creada por la API o Terraform, y cada otro interruptor del formulario empieza como lo guardaría la API: **Notificar a los propietarios** en una regla de propietario está activado, por ejemplo. Para pausar una regla sin eliminarla, desactiva **Habilitado** en su formulario de edición; la lista muestra una etiqueta verde **Habilitado** o gris **Deshabilitado** para cada regla. Las reglas de agrupación son la excepción: su formulario de creación muestra el interruptor **Habilitado**, ya activado.

**Una regla solo nombra registros de tu proyecto.** Los monitores, etiquetas, gravedades, políticas de guardia, roles y equipos que elige una regla son los de tu proyecto, y las personas son sus miembros: los selectores del formulario no ofrecen nada más. Las reglas guardadas por la API, Terraform o un flujo de trabajo se someten a lo mismo: una regla que nombra un registro de otro proyecto, un registro que no existe, o a alguien que no es miembro del proyecto se rechaza, y el error nombra el campo y el id. Editar una regla solo comprueba lo que añade la edición, así que una regla que nombra a alguien que ya dejó el proyecto todavía se puede guardar. Cuando una regla se ejecuta, solo añade como propietarios los equipos de tu propio proyecto y solo avisa mediante las políticas de guardia de tu propio proyecto.

### Cuando se eliminan los registros a los que se limita una regla

Una regla limitada a ciertos registros nunca empieza a aplicarse a todos porque esos registros se eliminen. Cuando se elimina el último registro de una de sus listas, como su único monitor, gravedad o etiqueta, o el único runbook, repositorio de código o servidor MCP que puede usar una regla de IA, OneUptime desactiva la regla en la misma eliminación, sea quien sea o lo que sea que elimine. Una regla que conserva otro registro en la lista conserva su límite, una regla guardada con la lista vacía a propósito se deja como está, y una condición que nombra un registro eliminado simplemente deja de coincidir con él.

La fila de la regla muestra entonces **Limitada a registros eliminados** junto a su estado: qué lista perdió qué registros, y cuándo. Su formulario de edición dice lo mismo sobre aquello a lo que se aplica, y el registro de auditoría anota el cambio como hecho por quien eliminó los registros. Para volver a usar la regla, edítala para elegir a qué se aplica y luego actívala. Activarla tal como está, desde la lista o por la API, se rechaza mientras la lista siga vacía; por la API, envía la lista en la misma actualización, vacía si la regla debe aplicarse a todos los registros.

Una regla que una eliminación vació antes de que OneUptime desactivara estas reglas se deja como está: nada la distingue de una regla guardada vacía a propósito. La excepción es una regla cuya lista aún contiene registros que están todos eliminados, que la actualización desactiva y marca del mismo modo. Si eliminaste monitores, etiquetas o gravedades a los que se limitaban reglas, revisa las reglas que se aplican a todos los registros.

## Reglas de etiquetas y de propietario de incidentes

**Incidentes → Reglas → Reglas de etiquetas** asigna etiquetas a los incidentes nuevos que coinciden, y **Reglas del propietario** les añade usuarios y equipos propietarios. **Alertas → Reglas** y **Mantenimiento programado → Reglas** tienen las mismas dos páginas y funcionan igual. Crear una regla lleva dos pasos: **Coincidencia**, las condiciones que debe cumplir un incidente, y luego **Etiquetas** (o **Propietarios**), lo que añade la regla. Su **Nombre** se rellena a partir de lo que eliges hasta que escribas un nombre propio, y la **Descripción** opcional (y el **Notificar a los propietarios** de una regla de propietario) espera en **Más campos**. Las reglas de etiquetas, de propietario y de privacidad también pueden coincidir por **Tipo de monitor**: un incidente coincide cuando uno de sus monitores es de ese tipo.

**Una regla puede heredar.** En **Etiquetas a añadir** (o **Propietarios**), la sección plegada **Heredar etiquetas** (o **Heredar propietarios**) contiene seis interruptores que también transmiten las etiquetas (o los propietarios) de los monitores, hosts, clústeres de Kubernetes, hosts de Docker, hosts de Podman y servicios del incidente. Una regla que hereda puede dejar **Etiquetas a añadir** vacío, y entonces recibe el nombre de aquello de lo que hereda (_Heredar etiquetas de: monitores, hosts_); una regla nueva que ni nombra ni hereda nada no se puede guardar, ni desde el formulario ni por la API o Terraform. Las reglas de episodios, en la pestaña **Reglas de episodios**, no tienen interruptores de herencia. En una regla de propietarios de incidentes o de alertas, **Heredar propietarios** termina con **Equipo del creador**: de los equipos que figuran ahí, cada uno en el que está la persona que declara el incidente o crea la alerta también pasa a ser propietario.

Una regla de propietarios de incidentes también puede pertenecer a equipos: **Equipos responsables**, en **Más campos**, dice quién puede editar o eliminar la regla (solo los miembros de esos equipos y los Administradores del proyecto), no a quién convierte la regla en propietario. Consulte [Reglas que pertenecen a equipos](/docs/permissions/index#reglas-que-pertenecen-a-equipos).

**Las reglas antiguas que no añaden nada** —guardadas antes de que OneUptime preguntara qué añaden— todavía se pueden renombrar, desactivar o eliminar, y la lista marca cada una con **No añade nada**. [Reglas de etiquetas y propietarios](/docs/configuration/label-and-owner-rules) explica el formulario paso a paso.

## Reglas de agrupación de incidentes

**Incidentes → Reglas → Reglas de agrupación** (`/dashboard/{projectId}/incidents/settings/grouping-rules`) reúne incidentes relacionados en un episodio. Cuando cae una base de datos y 20 monitores abren incidentes en cinco minutos, una regla puede poner los 20 en un episodio que tu equipo reconoce y resuelve a la vez. **Alertas → Reglas → Reglas de agrupación** hace lo mismo con las alertas.

**Empieza desde una plantilla.** Un proyecto sin reglas de agrupación ve siete reglas listas para usar en lugar de la lista vacía; una vez que hay reglas, **Crear desde plantilla** en la tarjeta abre las mismas siete. **Añadir regla** guarda una con un solo clic: habilitada, al final de la lista y aplicada a cada incidente nuevo. Edítala después como cualquier otra regla.

| Plantilla                                       | Agrupa                                                       | Ventana de tiempo |
| ----------------------------------------------- | ------------------------------------------------------------ | ----------------- |
| **Agrupar incidentes del mismo monitor**        | Un episodio por monitor                                      | 30 minutos        |
| **Agrupar incidentes en el mismo recurso afectado** | Un episodio por recurso afectado, aunque vengan de monitores distintos | 30 minutos        |
| **Agrupar incidentes que ocurren a la vez**     | Un episodio compartido, sea cual sea el monitor              | 10 minutos        |
| **Agrupar incidentes de servicios conectados** | Un episodio para los servicios que se llaman entre sí en el mapa de servicios | 30 minutos        |
| **Agrupar incidentes por gravedad**             | Un episodio por gravedad                                     | 30 minutos        |
| **Agrupar repeticiones del mismo incidente**    | Un episodio por título de incidente, sin tener en cuenta números ni mayúsculas | 1 hora |
| **Consolidar incidentes oscilantes** | Un episodio por monitor con 10 minutos de retraso de resolución y 30 minutos de ventana de reapertura | 30 minutos |

**O responde a dos preguntas.** **Crear regla personalizada**, o el botón de creación de la tarjeta, abre un formulario que empieza como una regla que ya funciona:

- **Agrupación** — **Agrupar incidentes por**: **Monitor**, **Recurso afectado**, **Todo junto**, **Servicios conectados**, **Gravedad**, **Título** o **Personalizado**. Personalizado añade un paso **Agrupar por** con los siete interruptores que hay detrás de las respuestas: **Agrupar por monitor**, **Agrupar por gravedad de incidente**, **Agrupar por título de incidente**, **Agrupar por etiquetas de incidente**, **Agrupar por etiquetas de monitor**, **Agrupar por servicios conectados** y **Agrupar por recurso afectado**. Las etiquetas agrupan por su conjunto exacto. **Agrupar solo los incidentes que llegan seguidos** está activado por defecto: un incidente solo se une a un episodio si llega dentro de la ventana de tiempo del incidente anterior del episodio. Desactivado, los incidentes que coinciden siguen uniéndose al episodio abierto hasta que se resuelve. **Nombre** sigue la respuesta hasta que escribas el tuyo, y **Habilitado** está activado.
- **Qué incidentes** — **Todos los incidentes**, donde empieza una regla nueva, agrupa cada incidente nuevo. **Solo los incidentes que cumplen las condiciones** abre las condiciones que acotan la regla.

Todo lo demás que puede hacer una regla está plegado en **Más campos**, al final del paso **Agrupación**, en tres grupos: **Guardia y propiedad** (las políticas de guardia que se ejecutan cuando la regla abre un episodio, **Propietarios del episodio** y las asignaciones de roles del episodio), **Ciclo de vida del episodio** (esperar más incidentes antes de abrir un episodio —un interruptor con un número—, después reabrir episodios resueltos recientemente, esperar antes de resolver un episodio y resolver episodios tranquilos, cada uno un interruptor con sus minutos) y **Detalles** (la descripción de la regla, las plantillas de título y descripción del episodio, mostrar episodios en las páginas de estado y las etiquetas del episodio). Plegado, su cabecera nombra lo que contiene, y cada ajuste que usa una regla dice su valor —"Políticas de guardia: 2", "Reabrir episodios resueltos recientemente: 30 minutos"—, así que editar una regla nunca oculta lo que hace. Abrirlo no añade ningún paso: **Crear regla de agrupación de incidentes** está en **Qué incidentes**, el último paso. El formulario de alertas no tiene ajustes de páginas de estado ni de roles de episodio.

Reabrir episodios resueltos recientemente es la única forma de que un episodio vuelva a subir por su lista de estados. Cuando un incidente que coincide llega dentro de los minutos configurados, OneUptime devuelve el episodio resuelto a tu estado de creación y le añade el incidente. Nadie más puede hacerlo: un cambio de estado de un episodio está sujeto al orden de tus estados de incidente exactamente igual que el de un incidente, ya se haga desde el panel, Slack, Microsoft Teams, la API o Terraform (consulta [El orden es una restricción real](/docs/incidents/states-and-severities#el-orden-es-una-restricción-real-no-una-preferencia-de-visualización)). La reapertura tampoco hace retroceder los incidentes del episodio: los que ya estaban resueltos siguen resueltos. Las reglas de agrupación de alertas reabren los episodios de alertas de la misma manera. Un episodio reabierto ejecuta de nuevo sus políticas de guardia, como uno nuevo.

**Los incidentes que añade una regla se anuncian juntos.** Los incidentes que una regla de agrupación añade a un episodio en los 10 segundos posteriores a que se sume uno se nombran en una sola entrada del feed del episodio, fechada cuando se sumó el primero de ellos, y esa entrada se publica una sola vez en el canal de Slack o Microsoft Teams del episodio. Una tormenta de mil incidentes es un mensaje, no mil. Los incidentes que añades tú, o mediante la API o un flujo de trabajo, se publican a medida que los añades. Las reglas de agrupación de alertas anuncian de la misma manera las alertas que añaden.

**Los avisos de un episodio nuevo van primero.** Sus reglas y sus avisos de guardia se ejecutan enseguida, en el servidor que lo abrió. Sus canales de Slack y Microsoft Teams y su mensaje **Episodio creado** se ejecutan después, en un trabajo en segundo plano, y cada worker ejecuta un número fijo de estos trabajos a la vez (`RECORD_CREATED_FOLLOW_UP_CONCURRENCY`, 20 por defecto): en una avalancha, esperan su turno en la cola, y los avisos de guardia nunca esperan en ella. Un episodio resuelto antes de que se ejecute su trabajo no recibe un canal propio; su mensaje **Episodio creado** sigue llegando a los canales que nombran tus reglas. Si ese servidor se detiene a mitad de camino (un despliegue o una caída), el trabajo toma el relevo alrededor de un minuto después. Ejecuta cada paso que no terminó, y una política que ya avisó no vuelve a avisar. Los episodios de alertas hacen lo mismo.

**Servicios conectados** agrupa los incidentes según el [mapa de servicios](/docs/telemetry/topology), que OneUptime dibuja a partir de tus trazas. Un incidente se une a un episodio abierto de la regla cuando uno de sus servicios —los vinculados a él en **Recursos afectados** y los vinculados a sus monitores— es, llama o es llamado por un servicio de un incidente que ya está en él, así que los incidentes de un fallo que se propaga a quienes lo llaman comparten un episodio. Conectado significa a una llamada de distancia: dos servicios que solo llaman a la misma base de datos o API externa no están conectados. Un incidente sin servicio se agrupa por su primer monitor. La columna **Agrupación** de la lista dice "Los incidentes de servicios conectados comparten un episodio". En la API y en Terraform es `groupByConnectedServices`, también en las reglas de agrupación de alertas.

**Esperar más incidentes** deja fuera de los episodios a un incidente aislado. Está desactivado hasta que lo activas, y entonces pregunta cuántos: **Abrir un episodio cuando haya 3 incidentes que coinciden en curso**, de 2 a 100. Mientras está activado, un incidente que no encuentra ningún episodio abierto de su grupo al que unirse, ni uno resuelto que reabrir, no abre un episodio: espera solo y solo avisa mediante sus propias políticas de guardia, como un incidente con el que no coincide ninguna regla. En cuanto hay ese número de incidentes del grupo en curso, contando el que llega, la regla abre un solo episodio con cada incidente que esperaba y el que llegó el último. El episodio toma el título, el monitor y la gravedad del primero de ellos y sube al más grave, y los incidentes posteriores se unen a él como de costumbre. Solo cuentan los incidentes que siguen en curso, así que un monitor que no deja de fallar y recuperarse nunca abre un episodio por sí solo, y mientras **Agrupar solo los incidentes que llegan seguidos** está activado, también deben haber llegado dentro de su ventana unos respecto de otros. Combínalo con **Todo junto** para abrir un episodio solo ante una caída que dispara varios monitores a la vez. Funciona con cualquier respuesta a **Agrupar incidentes por**: con **Título**, un problema recibe un episodio en cuanto se repite mientras el primero sigue abierto. La columna **Agrupación** de la lista dice «Abre un episodio cuando hay 3 incidentes que coinciden en curso». En la API y en Terraform son `enableMinimumIncidentCount` y `minimumIncidentCount`, y `enableMinimumAlertCount` y `minimumAlertCount` en una regla de agrupación de alertas.

> [!WARNING]
> Un incidente que espera solo avisa mediante sus propias políticas de guardia. Si las **Políticas de guardia** de la regla son las únicas que avisan para estos incidentes, un incidente aislado no avisa a nadie hasta que haya suficientes en curso.

La columna **Agrupación** de la lista dice qué hace cada regla —«Un episodio por monitor», «Los incidentes nuevos se unen mientras lleguen en los 30 minutos siguientes al anterior»—, con una nota por cada ajuste de ciclo de vida activado, por las políticas de guardia que ejecuta y por mostrar episodios en las páginas de estado. **Criterios de coincidencia** muestra a qué incidentes se aplica, y **Estado** si está activada.

**Propietarios del episodio** es un solo selector para personas y equipos, que se abre con **Añadir propietario**. Cada uno que eliges pasa a ser propietario de cada episodio que abre la regla: listado en la página **Propietarios** del episodio y notificado como cualquier otro propietario. Se añaden antes de que Slack y Microsoft Teams se enteren del episodio, así que una regla de notificación que pregunta quién es el propietario de un episodio publica su mensaje de creación. Solo se pueden elegir los equipos y los miembros de tu proyecto, y la API rechaza una regla que nombra un equipo de otro proyecto o a alguien que no es miembro. Quien deja el proyecto más tarde se omite, y quien tiene una invitación todavía pendiente pasa a ser propietario de los episodios que se abren después de unirse. Los propietarios se aplican a los episodios que la regla abre después de guardar; los episodios que abrió antes conservan los propietarios que tienen.

:::details Reglas guardadas con un asignado predeterminado
Las reglas guardadas antes de que el formulario preguntara por propietarios pueden tener todavía un equipo y un usuario predeterminados, que el formulario antes pedía como Default Assign To Team y Default Assign To User. Nada en OneUptime mostraba ese asignado predeterminado, así que no hacía responsable a nadie. Editar una regla así lo indica en la cabecera plegada de **Más campos** —**Asignado predeterminado**, y una frase debajo que te pide resolverlo—, y al desplegarla se ve, bajo **Propietarios del episodio**, una línea **Asignado predeterminado** que los nombra: **Añadir como propietarios** los convierte en propietarios de los episodios que la regla abra a partir de entonces, y **Eliminar** descarta el ajuste antiguo. Cualquiera de los dos surte efecto al guardar. Hasta que alguien lo haga, la regla lo conserva: la API lo sigue devolviendo como `defaultAssignToUser` y `defaultAssignToTeam`, y cada episodio nuevo lo sigue llevando como `assignedToUser` y `assignedToTeam` mientras nombre a un miembro y a uno de los equipos de tu proyecto, pero no convierte a nadie en propietario ni envía ninguna notificación.
:::

## Reglas de guardia de incidentes

**Incidentes → Reglas → Reglas de guardia** (`/dashboard/{projectId}/incidents/settings/on-call-rules`) es donde automatizas los avisos. La tarjeta, **Reglas de guardia de incidentes**, dice lo que hacen: activar automáticamente políticas de guardia para los incidentes que coincidan, para que respondan o como observadores a los que se mantiene informados. La página tiene dos pestañas: **Reglas de incidentes** y **Reglas de episodios**.

El formulario de creación tiene dos pasos:

:::steps
1. **Coincidencia** — **Todos los incidentes**, donde empieza una regla nueva, o **Solo los incidentes que cumplen las condiciones**, que abre las condiciones de la regla. Cada condición elige un criterio —**Monitores**, **Gravedades de incidente**, **Etiquetas de incidentes**, **Etiquetas del monitor**, **Título del incidente**, **Descripción del incidente**, **Nombre del monitor** o **Descripción del monitor**—, un operador y un valor, y se lee como una frase: «Si **Título del incidente** contiene `database`», «Y **Etiquetas del monitor** tiene alguno de _Production_».
2. **Políticas de guardia** — las políticas que activa esta regla, y el **Nombre** de la regla, que se rellena a partir de ellas ("Avisar a Platform on-call") hasta que escribas uno propio; su **Descripción** espera en **Más campos**. La regla empieza habilitada; su formulario de edición añade el interruptor **Habilitado**, y la lista muestra una etiqueta verde **Habilitado** o gris **Deshabilitado** por regla.
:::

Una regla avisa en cuanto un incidente coincide con ella. Para que espere al horario laboral, responde **¿Cuándo debe avisar esta regla?** en **Más campos** con **Solo en horario laboral**. El **Horario laboral** empieza de lunes a viernes, de 09:00 a 17:00, en tu propia zona horaria: elige otros días, otra **Hora de inicio** u **Hora de finalización**, u otra **Zona horaria**, y una frase bajo la opción dice lo que pasará. En la lista, la regla muestra su horario bajo su nombre. Un incidente que coincide fuera de ese horario recibe una ejecución que espera, como **Esperando**, y no avisa a nadie; cuando empieza el horario, la política activa su primera regla de escalado y escala como siempre. Si el incidente se reconoce o se resuelve antes, no se avisa a nadie. Si el incidente cambia mientras espera y ahora coincide con una regla que avisa de inmediato, por ejemplo porque se sube su gravedad, la ejecución empieza a avisar en ese momento, y el feed del incidente dice por qué.

El horario laboral también puede dejar fuera los festivos de un equipo: elige un calendario de festivos en **Festivos**, debajo del horario (consulta [Programaciones de guardia](/docs/on-call/schedules)), y un incidente que coincide en uno de sus festivos espera al siguiente día laborable. Con un horario laboral de lunes a viernes, de 08:00 a 16:00, en Europe/Copenhagen y un calendario que incluye el 25 de diciembre, un incidente de las 17:00 del jueves 24 de diciembre avisa a las 08:00 del lunes 28 de diciembre. En la lista, la regla indica bajo su nombre que no avisa en festivos. Por la API, el calendario es el `workingHoursHolidayCalendarId` de la regla.

El horario laboral que se escribe con la API, Terraform o el servidor MCP se ciñe a los días que nombra: el `startTime` y el `endTime` de cada franja semanal deben caer en su `startDay` y su `endDay` en la `workingHoursTimezone` de la regla, o la escritura se rechaza con un `400` que nombra la franja y da una hora del día nombrado para enviar. Un día que se omite se completa a partir de su hora, y una nueva `workingHoursTimezone` escrita sin el horario lo mantiene en su reloj, como hace el formulario. Al actualizar OneUptime, cada franja guardada cuyas horas caían en un día distinto del que nombraba, y en ninguna zona horaria en ese día, se movió al día que nombra a la misma hora del día, y así lo indicó el feed de cada política de guardia que activa la regla. Una franja que una zona horaria podía explicar se dejó como estaba, avisando como hasta ahora: la regla muestra **Horario laboral por revisar** bajo su nombre, y su formulario dice cómo se guardó la franja. Elige los días que quieres y luego guarda la regla. Lo mismo vale para las reglas de alertas, de episodios de alerta y de episodios de incidente.

Una regla avisa a las personas de sus políticas para que respondan: reconocer el aviso reconoce el incidente. Para mantener informado a un equipo mientras otro responde, como un equipo de supervisión al que se avisa de cada incidente crítico, responde **Avisar a las personas de estas políticas como** en **Más campos** con **Observadores**. Su aviso dice que son observadores, y reconocerlo solo dice que lo han visto: el incidente no se reconoce, no se detiene el aviso de nadie más y nadie pasa a ser su Comandante de incidente. Su aviso sigue hasta que uno de ellos responde o el incidente se resuelve, y una regla de Slack o Microsoft Teams que invita a los responsables de guardia al canal del incidente los deja fuera. En la lista, la regla dice bajo su nombre que avisa como observadores. Una política que una regla coincidente avisa para responder y otra como observadores avisa para responder.

Las reglas se ejecutan cuando se declara un incidente, y de nuevo cada vez que cambian su gravedad o sus etiquetas mientras está abierto. Cuando se sube a una gravedad con la que coincide una regla, o recibe una etiqueta con la que coincide alguna, las políticas de esa regla avisan en ese momento, para responder o como observadores, y el feed del incidente dice que la regla ahora coincide con él, y por qué. Una política que ya avisó sobre el incidente no vuelve a avisar, salvo que avisara como observadores y ahora se le pida responder. No se deshace nada cuando el incidente deja de coincidir, y cambiar el título, la descripción o el monitor no vuelve a ejecutar las reglas.

Una regla puede pertenecer a equipos. **Equipos responsables**, en **Más campos**, la reserva a los equipos que elija: solo sus miembros y los Administradores del proyecto pueden editarla o eliminarla, y todos los demás que ven las reglas la ven en modo de solo lectura. Una regla que no pertenece a ningún equipo la puede cambiar cualquiera que pueda editar reglas de guardia, y las reglas de episodios también pueden pertenecer a equipos. Consulte [Reglas que pertenecen a equipos](/docs/permissions/index#reglas-que-pertenecen-a-equipos).

### Cómo se resuelve la coincidencia

Las reglas que trae la propia página merecen interiorizarse:

- Con dos o más condiciones eliges **Coincidir con todas** (cada condición debe cumplirse) o **Coincidir con cualquiera** (basta con una). Una regla sin condiciones coincide con todos los incidentes.
- Un criterio de lista —**Monitores**, **Gravedades de incidente**, **Etiquetas de incidentes**, **Etiquetas del monitor**— usa **Tiene alguno de**, **Tiene todos los** o **No tiene ninguno de** los valores que elijas.
- Un criterio de texto —el título y la descripción del incidente, los nombres y descripciones de sus monitores— usa **Contiene**, **No contiene**, **Es igual a**, **No es igual a**, **Empieza por** o **Termina en**, sin distinguir mayúsculas, o **Coincide con el patrón** / **No coincide con el patrón** para una expresión regular sin distinguir mayúsculas o un comodín `*`. Una condición de texto nueva empieza en **Contiene**.
- **Se activan todas las reglas que coinciden.** No hay prioridad ni cortocircuito.
- El conjunto de políticas que se ejecuta de verdad es la unión de las políticas de cada regla que coincide más cualquier política adjunta al incidente a mano o por una plantilla, sin duplicados, para que cada política se ejecute como mucho una vez. Cuando dos reglas que coinciden activan la misma política, avisa en cuanto cualquiera de ellas lo permite: de inmediato gana al horario laboral.

> [!NOTE]
> La gravedad es un criterio de coincidencia aquí y en ningún otro sitio. Una gravedad de incidente no tiene ningún campo de guardia: elegir «Incidente crítico» no avisa, por sí solo, a nadie. Si quieres que la gravedad dirija los avisos, escribe una regla de guardia que coincida con ella.

## Adjuntar políticas de guardia directamente

Las reglas no son la única vía. Cada incidente lleva su propia lista de políticas de guardia, que aparece como el campo **Política de guardia** en el paso **Guardia y roles** del asistente de declaración y en el paso **Guardia** de una plantilla de incidente. Su descripción dice cuándo se activan: en cuanto se declara el incidente.

Cuando se crea un incidente, OneUptime ejecuta las reglas de etiquetas, luego las reglas de guardia (que añaden sus políticas coincidentes a la lista del incidente), luego las reglas de runbook, y si la lista resultante no está vacía, se ejecuta cada política que contiene. Las ejecuciones van en paralelo y se resuelven de forma independiente, así que el fallo de una política no detiene a las demás. Cada ejecución se marca con el incidente que la desencadenó y con el tipo de evento de notificación de incidente creado.

Para ver qué ocurrió, abre el incidente y elige **Ejecuciones de guardia** en su menú lateral (`/dashboard/{projectId}/incidents/{incidentId}/on-call-policy-execution-logs`).

## Dirigir los incidentes desde flujos de trabajo

Los disparadores de flujo de trabajo de los incidentes no se escriben a mano: OneUptime los genera a partir de los modelos de datos, así que cada modelo de la familia de incidentes recibe los componentes **Al crear X**, **Al actualizar X**, **Al crear o actualizar X** y **Al eliminar X**, con el nombre singular del modelo. Los principales son **Al crear Incidente**, **Al actualizar Incidente**, **Al crear o actualizar Incidente** y **Al eliminar Incidente**. Los encontrarás en el panel **Añadir desencadenante** en `/dashboard/{projectId}/workflows`, en **Recursos de OneUptime** → **Incidente**; los dos primeros también están en **Populares**.

La misma generación te da disparadores para la propia configuración: **Al crear Estado del incidente**, **Al actualizar Gravedad del incidente**, **Al crear Plantilla de incidente**, **Al crear Plantilla de nota de incidente**, **Al crear Cronología de estados del incidente**, **Al crear Nota pública del incidente**, **Al crear Nota interna del incidente**, **Al crear Regla de guardia de incidentes**, **Al crear Rol de incidente**, **Al crear Miembro de incidentes** y más. Cada modelo recibe también los componentes de acción correspondientes —**Buscar Incidente (individual)**, **Crear Incidente (individual)**, **Actualizar Incidente (individual)**, **Eliminar Incidente (individual)** y sus equivalentes para muchas filas—, así que un disparador y una acción con nombres parecidos están uno junto a otro en la misma categoría. **Al crear Incidente** inicia un flujo de trabajo; **Crear Incidente (individual)** abre un incidente.

Algunos detalles que importan cuando los conectas:

- **Al actualizar X** admite un argumento opcional **Campos que vigilar** que acota el disparador a las actualizaciones que cambian campos concretos, sea cual sea su nuevo valor: un interruptor desactivado o un campo borrado también cuentan. Un campo guardado con el valor que ya tiene no es un cambio, así que un formulario de edición que lo devuelve en cada guardado no despierta el flujo de trabajo. Déjalo vacío para dispararlo con cualquier cambio. Si una actualización llega sin registro de qué campos cambiaron, el filtro se omite y el flujo de trabajo se ejecuta de todos modos.
- **Al crear o actualizar X** se ejecuta una vez por cada registro nuevo y una vez por cada actualización que su propio **Campos que vigilar** deja pasar, así que un solo flujo de trabajo cubre ambos casos. Además del registro, pasa `what-happened`: `created` o `updated`.
- **Al crear X**, **Al actualizar X** y **Al crear o actualizar X** admiten un argumento obligatorio **Campos que pasar**; **Al eliminar X** no admite argumentos.
- Los cuatro exponen un único puerto de salida **Éxito**, y cada uno acepta un argumento de ID para que puedas ejecutar el flujo de trabajo a mano sobre un registro.
- Los nombres vienen del nombre singular del modelo, no del nombre de su tabla; por eso ves **Al crear Equipo propietario del incidente** y **Al crear Usuario propietario del incidente** en lugar de nombres con forma de tabla.
- No hay disparadores para las definiciones de campos personalizados de incidente. Ese modelo es el único miembro de la familia de incidentes con los flujos de trabajo desactivados.

Para construir el resto del flujo de trabajo, consulta [Crear un flujo de trabajo](/docs/workflows/authoring) y [Variables de flujo de trabajo](/docs/workflows/variables).

## Qué leer después

:::cards
- [Declarar un incidente](/docs/incidents/declaring-incidents): Dónde aparecen las plantillas, los campos personalizados y los roles al declarar.
- [Estados y severidades de incidentes](/docs/incidents/states-and-severities): Las páginas de ajustes de estados y gravedades, y qué hacen los indicadores.
- [Alertas vinculadas](/docs/incidents/linked-alerts): Qué hacen los interruptores de alertas vinculadas con las alertas de un incidente.
- [Visión general de los flujos de trabajo](/docs/workflows/index): Automatiza sobre los disparadores de incidentes.
:::
