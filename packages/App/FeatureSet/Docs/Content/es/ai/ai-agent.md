# Código

Código es donde le pides a OneUptime AI que trabaje en tus repositorios, como se lo pedirías a un agente de programación: corregir un bug, escribir tests, explicar el código, hacer un cambio. Se abre en el cuadro donde pides, con el repositorio y la rama elegidos en él y todas las tareas debajo; la página de una tarea es una conversación en la que puedes responder. OneUptime también inicia tareas por su cuenta, a partir de excepciones, trazas e investigaciones. Un [Runner](/docs/runbooks/agents) clona el repositorio, escribe el cambio en una rama nueva, lo compila y lo prueba, y abre un pull request. Una persona revisa y fusiona cada uno: el Runner puede subir ramas y abrir pull requests, nada más.

:::cards
- [Pedirle a la IA en un repositorio](#pedirle-a-la-ia-en-un-repositorio): Una petición con tus propias palabras, con el contexto que necesita.
- [La conversación de una tarea](#la-conversación-de-una-tarea): Lo que hizo la IA, lo que cambió y tu respuesta.
- [Cómo funciona una ejecución de corrección](#cómo-funciona-una-ejecución-de-corrección): De un clic a un pull request, paso a paso.
- [Dónde empiezan las tareas de corrección](#dónde-empiezan-las-tareas-de-corrección): Las tareas que inicia OneUptime, y lo que hace cada pull request.
- [Telemetría de producción en una corrección](#telemetría-de-producción-en-una-corrección): Lo que una corrección lee de producción mientras escribe el cambio.
- [Revisión de producción de pull requests](#revisión-de-producción-de-pull-requests): Lo que producción dice del código que cambia cada pull request.
- [Conectar un repositorio](#conectar-un-repositorio): GitHub, GitLab, Forgejo o Gitea, o cualquier servidor Git.
- [Antes de empezar](#antes-de-empezar): Un modelo, un repositorio conectado y un Runner.
- [Cuando una corrección falla](#cuando-una-corrección-falla): Qué pasa con una ejecución que falla, se detiene o espera.
:::

> [!TIP]
> También puedes iniciarlo desde GitHub. Menciona la GitHub App de OneUptime en un issue o en un pull request y implementa, revisa o reseña allí mismo: consulta [GitHub App](/docs/ai/github-app). Es el mismo agente, el mismo Runner y los mismos límites; solo cambia el disparador.

## Pedirle a la IA en un repositorio

:::steps
### Abre Código

Abre **Productos → Código**. Se abre en **¿Qué debe hacer la IA?**: el cuadro donde pides, con todas las tareas debajo, las más recientes primero; fíltralas según cómo van, cada filtro con su número, o búscalas por título o número. Si todavía no hay ningún repositorio, ofrece en su lugar **Conectar GitHub**, con GitLab, Forgejo o Gitea y cualquier servidor Git debajo (consulta [Conectar un repositorio](#conectar-un-repositorio)). **Repositorios**, en su menú lateral, muestra los repositorios en los que la IA puede trabajar, y agrupa bajo **No conectado** los que OneUptime ya no alcanza. La página de cada repositorio tiene el mismo cuadro para ese repositorio. En ambas páginas puedes marcar las tareas que fallaron o se detuvieron, en los repositorios en los que puedes pedirle algo a la IA, y volver a intentarlas todas con **Reintentar seleccionadas**; una tarea que no se puede volver a intentar dice por qué.

### Elige el repositorio y la rama

El cuadro empieza en el repositorio que elegiste la última vez. Elige otro en su fila inferior y, al lado, la rama de la que parte la tarea: la rama principal del repositorio, marcada como **Predeterminado**, hasta que elijas otra. La IA crea su rama a partir de la que elijas y abre su pull request hacia ella.

### Di lo que quieres

Escribe el cambio, el bug o la pregunta con tus propias palabras. Mientras no se haya pedido nada, Código sugiere algunas en **Prueba a pedir**.

### Añade contexto

Haz clic en **Añadir contexto** para darle a la IA lo que necesita: un archivo o una carpeta del repositorio, una nota, un enlace o un registro del proyecto. OneUptime lee cada registro al enviar la petición, con tus permisos, y guarda lo que recibió la IA.

### Inicia la tarea

Haz clic en **Iniciar tarea** o pulsa Intro. Se abre la página de la tarea, y el trabajo de la IA aparece ahí a medida que ocurre.
:::

| Contexto | Lo que recibe la IA |
| --- | --- |
| **Archivo o carpeta** | Una ruta del repositorio, que la IA lee primero. |
| **Nota** | Texto que pegas: un error, una especificación, una línea de log. |
| **Enlace** | Una dirección web, como referencia. |
| **Incidente** o **Alerta** | Su estado, su descripción y su causa raíz, tal como están al enviar la petición. |
| **Excepción** | Su mensaje y su stack trace. |
| **Monitor** | Su tipo, su estado y su descripción. |
| **Traza** | Sus spans: sus nombres, tiempos y errores. |
| **Registros** | Las últimas 20 líneas de log que contienen tu búsqueda, de la última hora, el último día o la última semana. |
| **Perfil de rendimiento** | Adónde va el tiempo de una función en los perfiles de su servicio: quién la llama, qué llama y sus líneas más calientes. |

Una petición lleva como máximo 10 elementos de contexto. Los tokens, claves, contraseñas, direcciones de correo, números de teléfono y números de la Seguridad Social en lo que lee OneUptime se ocultan antes de que la IA los vea, como en todos los sitios donde OneUptime AI lee tus datos.

## La conversación de una tarea

La página de una tarea es una conversación: lo que se pidió y el contexto añadido, y luego el turno de la IA: los pasos que da a medida que los da (los archivos que leyó y editó, lo que buscó, los comandos que ejecutó), su respuesta, los archivos que cambió con su diff, y el pull request. La parte de arriba de la página dice dónde trabaja la tarea (su repositorio y la rama de la que partió), cuántos archivos y líneas cambió, cuánto tiempo ha trabajado la IA en ella, con un botón a su pull request, y cómo va la tarea:

| Estado | Qué significa |
| --- | --- |
| **En cola** | Espera a que un Runner la tome. |
| **Reintentando** | Un turno que la IA vuelve a intentar por sí sola dice qué intento viene ahora y cuándo; **Reintentar ahora** lo inicia al momento. |
| **Trabajando…** | La IA está en ello. **Detener** la detiene; lo que subió se queda en la rama. |
| **Esperándote** | La IA hizo una pregunta. Respóndela en el cuadro de abajo. |
| **Hecho** | La IA terminó: su respuesta, y el pull request si cambió código. |
| **Fallido** | El turno no pudo terminar, y dice por qué, y tras cuántos intentos cuando la IA lo volvió a intentar por sí sola. **Volver a intentar** pide lo mismo otra vez. Una corrección que inició OneUptime se vuelve a pedir con aquello de lo que partió, salvo que ya haya podido subir una rama o abrir un pull request: entonces el turno lo dice en su lugar. |
| **Detenido** | Alguien la detuvo. **Volver a intentar** pide lo mismo otra vez. |

Para seguir, escribe en el cuadro de abajo, que sigue a la vista mientras la conversación se desplaza: responde a la IA, añade contexto o pide cambios. Cada respuesta es el siguiente turno de la misma tarea: trabaja en la misma rama y sube al mismo pull request mientras siga abierto. Una tarea hace un turno cada vez, así que el cuadro espera mientras la IA trabaja. El **Registro** de cada turno es la constancia literal de lo que hizo. En una tarea con más de un turno, un selector en la parte superior de la página **Registro** pasa de un turno a otro. Una tarea con más de 200 turnos muestra su primer turno y sus 199 más recientes, con una línea entre ellos que dice cuántos turnos anteriores no se muestran. La parte de arriba de la página sigue contando cada turno. **Mostrar turnos anteriores**, bajo esa línea, muestra los 50 turnos anteriores a los que se ven, cada vez que lo pulsas, y el selector de la página **Registro** también los lista. Una tarea se abre por su parte de arriba; mientras su turno más reciente no está a la vista, **Ir a lo más reciente** sobre el cuadro te lleva allí.

Quien puede leer un repositorio lee sus tareas. Pedirle algo a la IA, responder y detener una tarea requieren permiso para editar el repositorio, y también ver el diff de un cambio: los demás ven qué archivos cambiaron. Las tareas que OneUptime inicia por su cuenta (abajo) también están en su repositorio, como conversaciones en las que puedes responder.

Una tarea sobre un incidente o una alerta privados, iniciada desde su investigación o desde una de sus correcciones, solo la leen, con sus respuestas y su pull request, quienes pueden leer el registro y, una vez eliminado el registro, solo los Propietarios del proyecto y los Administradores del proyecto. Una tarea sobre una excepción, un hallazgo de AI Insights o los registros, las trazas o el rendimiento de un servicio la leen quienes pueden leer el servicio u otro recurso del que trata y, una vez eliminados la excepción o el hallazgo, solo los Propietarios del proyecto y los Administradores del proyecto. Lo mismo vale para una tarea cuya petición o cuyas respuestas llevan una excepción, un monitor o los registros o un perfil de rendimiento de un servicio. Lo que OneUptime AI hace después en el pull request de una de estas tareas, como una reseña o una revisión, lo leen las mismas personas. Para los demás, las listas, filtros, búsquedas y recuentos del repositorio la dejan fuera. Consulta [Incidentes, alertas y episodios privados](/docs/permissions/index#incidentes-alertas-y-episodios-privados).

También una tarea que contiene un incidente o una alerta privados: una pedida con él como contexto, una a la que una respuesta lo añadió y la tarea de una acción de seguimiento de un post mortem. Una tarea que contiene varios solo la leen quienes pueden leer todos ellos. El diálogo que añade un incidente o una alerta a una petición lo indica.

## Cómo funciona una ejecución de corrección

```mermaid title="De un clic a un pull request"
flowchart TB
    S["Una petición, un<br/>botón o un<br/>disparador"] --> Q["Se pone en cola<br/>una tarea de<br/>corrección"]
    Q --> R["El Runner del<br/>repositorio la toma"]
    R --> C["Clona el repositorio<br/>y crea una rama"]
    C --> A["El agente de código<br/>escribe el cambio"]
    A -->|"en un Runner propio"| V["Compila y prueba<br/>el cambio como<br/>dice AGENTS.md"]
    V -->|"un fallo"| A
    V --> P["Commit, push y<br/>apertura de un<br/>pull request"]
    A -->|"en el Runner global"| P
    P --> H["Una persona lo revisa<br/>y lo fusiona"]
```

1. Haces clic en **Iniciar tarea** en Código, o en **Corregir con IA** en una excepción sin resolver, u otro botón o disparador inicia una tarea (consulta [Dónde empiezan las tareas de corrección](#dónde-empiezan-las-tareas-de-corrección)).
2. La tarea se pone en cola en su repositorio, y el Runner en el que trabaja el repositorio la toma: el que elige, si no el Runner predeterminado del proyecto, y si no un Runner global (consulta [Elige el Runner del repositorio](#elige-el-runner-del-repositorio)).
3. El Runner obtiene el contexto de la tarea. Para una petición, son sus palabras, el contexto añadido y la conversación hasta ahora; para una excepción, su tipo, su mensaje y su stack trace.
4. Clona el repositorio en un espacio de trabajo propio y crea una rama. Una corrección de una excepción se llama `oneuptime-fix-exception-` seguido de los primeros caracteres del id de la ejecución. Una petición parte de la rama elegida cuando se hizo, y su pull request se abre hacia ella. Una respuesta trabaja, en cambio, en la rama del pull request abierto de la tarea.
5. Un agente de código, impulsado por el proveedor de LLM de tu proyecto, lee el código y escribe el cambio. El servidor de OneUptime hace las llamadas al LLM, así que el Runner nunca tiene la clave de API de tu proveedor, y cada llamada se mide y aparece en los registros de IA. Una corrección de una excepción, de una traza lenta o de un incidente también lee datos de producción mientras trabaja: las excepciones, las trazas, los logs y las métricas de los servicios del repositorio (consulta [Telemetría de producción en una corrección](#telemetría-de-producción-en-una-corrección)).
6. En un Runner propio, el agente de código compila y prueba su cambio como indica el `AGENTS.md` del repositorio antes de hacer ningún commit, y repara lo que falla (consulta [Verificación antes del pull request](#verificación-antes-del-pull-request)).
7. El Runner hace el commit, sube la rama, abre el pull request (para una petición, solo si cambió código) y borra el espacio de trabajo.

La página desde la que se inició la tarea muestra su estado en directo. Cada tarea aparece en su repositorio, en **Productos → Código**: su página es su conversación, y el **Registro** de cada turno tiene una línea por cada llamada al LLM, por cada archivo que el Runner leyó o escribió y por cada comando que ejecutó.

Una ejecución hace tantas llamadas al LLM y consultas de telemetría de producción como necesite su trabajo, dentro de su límite de tiempo: 120 minutos, salvo que el proyecto fije otro. El proyecto puede limitar más cada ejecución en **Límites por ejecución**, en **Más ajustes** de **Ajustes del proyecto → IA → Funciones de IA**; una ejecución que alcanza un límite termina con un resumen del trabajo hecho hasta entonces. Un Runner anterior a esta versión sigue deteniendo una ejecución a las 40 llamadas al LLM y 100.000 tokens de salida: actualízalo para quitarlos. Las ejecuciones de corrección también cuentan para los límites diarios de IA del proyecto, cuando el proyecto los fija.

## Dónde empiezan las tareas de corrección

| Dónde | Clic | El pull request |
| --- | --- | --- |
| La página **Corregir con IA** de una excepción | **Corregir con IA** | Corrige el error detrás de la excepción. Para un error esperado, como una entrada no válida, en cambio gestiona mejor el error: saca los datos de usuario del mensaje, valida la entrada antes y marca el error como gestionado, sin cambiar el comportamiento. |
| **Otras tareas de IA** en la página **Corregir con IA** de una excepción | **Iniciar** en **Escribir una prueba de regresión** | Añade una prueba que reproduce la excepción y falla hasta que se corrige el error. |
| **Otras tareas de IA** en la página **Corregir con IA** de una excepción | **Iniciar** en **Corregir el código** o **Gestionar mejor el error** | El tipo de corrección que **Corregir con IA** no hace para la excepción. |
| El paso **Remediación** de la tarjeta **OneUptime AI** de un incidente o una alerta | **Abrir pull request de corrección** | Corrige la causa raíz que publicó la investigación (consulta [Correcciones de código automáticas a partir de investigaciones](#correcciones-de-código-automáticas-a-partir-de-investigaciones)). |
| Una traza que vale la pena corregir | **Acelerar con IA** | Corrige el patrón lento que nombra el botón, como una consulta N+1 o llamadas que podrían ir en paralelo. |
| La página **Registros** de un servicio | **Mejorar los registros** | Hace que los logs del servicio sean estructurados, con la severidad correcta y vinculados a sus trazas, sin cambiar el comportamiento. |
| La página **Trazas** de un servicio | **Mejorar el trazado** | Añade spans y atributos donde falta el tracing del servicio, sin cambiar el comportamiento. |
| Una función en **Perfiles** | **Corregir con IA** | Hace que la función haga el mismo trabajo con menos tiempo o memoria, con su perfil como evidencia. |

Estos botones solo aparecen donde pueden iniciar una tarea. Con la IA desactivada para el proyecto, no aparece ninguno y el menú lateral de una excepción no tiene **Corregir con IA**. **Mejorar los registros** y **Mejorar el trazado** aparecen en cuanto hay un repositorio conectado y nada impide trabajar en él a la IA (como el plan, los créditos de IA agotados o ningún Runner en línea), y **Acelerar con IA** solo en una traza que vale la pena corregir (consulte [Explorador de trazas](/docs/telemetry/traces-explorer)). El botón **Corregir con IA** de una función solo aparece en el código propio de la aplicación que ocupa al menos el 5 % del tiempo o la memoria del perfil, o cuya proporción creció 3 puntos o más desde la ventana con la que se compara (consulta [Perfiles](/docs/telemetry/profiles)).

**Abrir pull request de corrección**, **Acelerar con IA**, **Mejorar los registros** y **Mejorar el trazado** inician una tarea en tu nombre, así que cada uno trabaja solo en un repositorio que puedes usar en Code: uno que puedes leer y en el que puedes pedirle a OneUptime AI que trabaje, lo que requiere permiso para editarlo. Si no puedes usar ninguno de los repositorios conectados, no se te ofrecen estos botones. Con varios de los tuyos conectados y ninguno asociado al monitor del incidente o de la alerta, al servicio o al código de la traza, o al servicio, el botón pregunta primero qué repositorio contiene el código, y ofrece solo los tuyos. La tarea se queda en ese repositorio, aunque los repositorios cambien antes de que empiece. Los pull requests de corrección que OneUptime AI abre por sí mismo (ver abajo) trabajan, en cambio, en los repositorios que permiten sus reglas de IA.

Para abrir la página **Corregir con IA** de una excepción, abre la excepción en **Productos → Observabilidad → Excepciones** y elige **Corregir con IA** en su menú lateral. Una excepción resuelta o archivada tiene que marcarse primero como no resuelta.

OneUptime AI también inicia tareas de corrección por su cuenta: a partir de una investigación que encuentra un cambio de código, de una que termina sin conclusión porque faltaba telemetría, y de los AI Insights sobre excepciones y trazas lentas. Cada una tiene su propio interruptor; consulta [Correcciones de código automáticas](/docs/ai/ai-sre#correcciones-de-código-automáticas).

## Telemetría de producción en una corrección

OneUptime ya recoge lo que hace tu código en producción, así que una corrección no tiene por qué basarse solo en un stack trace. Mientras el agente de código trabaja, puede consultar la telemetría de producción de los servicios del repositorio:

| Lee | Para qué |
| --- | --- |
| **Excepciones** | Los grupos de excepciones lanzadas en determinados archivos o en una función: cuántas veces en los últimos días, desde qué versión, y la traza de una ocurrencia reciente. |
| **Trazas** | El perfil de latencia y de errores de un endpoint o de una operación, y los spans de una traza. |
| **Registros** | Las líneas de log de un servicio, por periodo, severidad, texto o traza. |
| **Métricas** | Una métrica que reporta un servicio, a lo largo del tiempo; sin un nombre, las métricas que reporta. |
| **Incidentes** | Los incidentes que afectaron a los servicios, o para los que se abrió una corrección de OneUptime en este repositorio, con su causa raíz y su post mortem. |
| **Despliegues** | Los despliegues recientes y otros cambios de los servicios, cada uno con el veredicto de OneUptime sobre si perjudicó a su servicio. |

| Tarea | Qué comprueba |
| --- | --- |
| **Corregir con IA** en una excepción | Cuántas veces se lanza ahora y desde qué versión, los logs y la traza de una ocurrencia. |
| **Acelerar con IA** | Cuánto tráfico tiene la operación y lo lenta que es en todas sus trazas, no solo en la analizada. No cambia nada cuando la operación ya no es lenta. |
| **Abrir pull request de corrección**, y las correcciones abiertas automáticamente a partir de investigaciones | Los despliegues anteriores al incidente, sus errores, logs y operaciones lentas, y si la causa ya se había dado antes. |
| `@oneuptime review` desde GitHub | Lo que dicen los datos de producción sobre el código cambiado (consulta [Reseñas con contexto de producción](/docs/ai/github-app#reseñas-con-contexto-de-producción)). |

La descripción del pull request dice qué consultó el agente y qué encontró. Las demás tareas, como las pruebas de regresión y las mejoras de los registros o del trazado, no consultan producción.

Lo que el agente puede leer lo decide el servidor de OneUptime, a partir de la propia tarea:

- **Solo lectura.** Las consultas se ejecutan en el servidor de OneUptime, nunca en el Runner, que no tiene ninguna credencial que lea telemetría. Nada de lo que hacen puede cambiar tu proyecto.
- **Este proyecto, y solo los servicios de este repositorio.** No los asignas tú: son los servicios para los que OneUptime encuentra este repositorio, del mismo modo que encuentra el repositorio de una corrección - los stack traces de sus excepciones pasan por sus archivos, se llaman como él o es el único repositorio del proyecto. No se puede leer la telemetría de otro servicio.
- **Sin incidentes privados**, y los tokens, claves, contraseñas, direcciones de correo, números de teléfono y números de la Seguridad Social se ocultan antes de que el agente vea un resultado, como en todos los sitios donde OneUptime AI lee tus datos.
- **Lo que todos pueden leer.** Lo que encuentra el agente acaba en una pull request, que pueden leer personas ajenas a tus roles de OneUptime. Donde un equipo, un rol personalizado o una clave de API lee servicios o incidentes solo según el propietario o la etiqueta, el agente omite los que un propietario o una etiqueta apartan, salvo que su tarea trate de ellos.
- **Acotado.** Por el límite de tiempo de la ejecución, y por **Llamadas a herramientas por ejecución** cuando el proyecto lo fija: cada consulta es una llamada a herramienta.

Cuando ningún servicio corresponde al repositorio, la tarea se ejecuta sin telemetría de producción, como antes.

## Revisión de producción de pull requests

OneUptime sabe lo que hace tu código en producción, así que puede revisar una pull request con lo que nadie ve al leer el diff. Activa **Revisar pull requests frente a producción**, en **Más ajustes** de la página **Ajustes** de un repositorio en Código, y cada pull request que alguien con acceso de escritura abre o actualiza recibe un comentario que dice lo que producción muestra del código que cambia. El comentario se edita en su sitio con cada push, y la página **Revisiones de producción** del repositorio en Código guarda cada revisión, con **Volver a revisar**.

Funciona en repositorios de GitHub, GitLab, Forgejo y Gitea. GitHub avisa a OneUptime cuando una pull request se abre o cambia; un repositorio de GitLab, Forgejo o Gitea se lee cada minuto, con su token de acceso, en busca de las pull requests que cambiaron. En GitLab, cada palabra es la de GitLab: un merge request, y el interruptor se llama **Revisar merge requests frente a producción**.

| Lo que lee | Del código que cambia la pull request |
| --- | --- |
| **Excepciones** | Las excepciones lanzadas en las líneas, funciones y archivos modificados en los últimos 7 días, con las nuevas y las no controladas marcadas. |
| **Operaciones** | Las operaciones trazadas que ejecutan el código modificado en la última hora: sus spans, sus errores y su p95. |
| **Funciones costosas** | Las funciones del código modificado que ocupan una parte de los perfiles de los servicios en la última hora. |
| **Incidentes** | Los incidentes de los servicios de los últimos 30 días que siguen abiertos, o cuya causa raíz o post mortem menciona el código modificado. Nunca un incidente privado. |
| **Despliegues** | Los despliegues de los servicios de los últimos 7 días que OneUptime sospecha de una regresión. |
| **Datos** | Las tablas vigiladas que sus migraciones y modelos de dbt eliminan, renombran o cambian de tipo, con los servicios cuyas consultas del último día usan una columna cambiada, las tablas construidas a partir de ellas y sus productos de datos. |
| **Datos sensibles** | El propio cambio, leído de su diff antes de que se fusione: los datos personales o secretos que su código escribe en registros, spans, métricas, prompts de IA y sesiones grabadas, los almacenes de datos que su código de infraestructura deja abiertos y las columnas que sus migraciones y modelos añaden para datos personales, contraseñas o datos de tarjetas. |

Cuando producción dice algo, OneUptime AI lo lee junto al diff y añade **Qué vigilar**: unos pocos puntos breves, cada uno basado en los datos. Lee con el proveedor de LLM predeterminado del proyecto, salvo que **Proveedor de LLM de la revisión de producción**, en **Más ajustes** de la página **Ajustes** del repositorio, elija otro de los proveedores del proyecto o uno global. Solo se ejecuta mientras la IA está activada en el proyecto, como mucho 10 veces al día por pull request y 100 por repositorio, y se mide como cualquier llamada de IA; los datos se leen siempre sin ella. Cuando producción no muestra nada del cambio y su diff no contiene datos sensibles, OneUptime no publica ningún comentario.

- **Solo agregados.** El comentario contiene recuentos, duraciones y nombres de código: nunca el mensaje de una excepción, una línea de registro, el título de un incidente ni datos personales. Su sección de datos sensibles solo cita las propias líneas de la pull request y nombra tipos de datos, nunca un valor.
- **Incidentes privados.** Una revisión nunca nombra un incidente privado. Si un incidente de una revisión se vuelve privado después, Code lo omite de la revisión para quienes no pueden leerlo, junto con los recuentos y los puntos de OneUptime AI sobre él. El comentario de la pull request se queda como se publicó.
- **Los repositorios públicos reciben un enlace.** Cualquiera puede leer las pull requests de un repositorio público, así que allí el comentario enlaza a la revisión en OneUptime, que solo los miembros del proyecto pueden abrir, debajo de su sección de datos sensibles, que solo dice lo que muestra el diff. **Comentario de revisión de producción**, en **Más ajustes** de la página **Ajustes** del repositorio, puede publicar **Solo un enlace a la revisión** en todos, sin sección de datos sensibles, o **La revisión, incluso en un repositorio público**.
- **La lee todo el que puede leer el repositorio.** Una revisión nombra lo que la producción muestra de los servicios del repositorio, y cada tabla, servicio, dashboard y producto de datos al que llega un cambio en los datos, sea quien sea su propietario y lleven las etiquetas que lleven: lo que un cambio rompería es justo para lo que sirve una revisión. Publica **Solo un enlace a la revisión** para mantenerla dentro de OneUptime.
- **Los colaboradores externos no pueden iniciar una.** Una pull request se revisa sola solo cuando su autor, y quien haya hecho push en ella, pueden escribir en el repositorio; en GitLab, Forgejo y Gitea, solo la de una rama del propio repositorio. La de cualquier otra persona - un colaborador externo, un fork, un bot - se revisa cuando alguien con acceso de escritura la pide: **Revisar una pull request**, en la página **Revisiones de producción** del repositorio, toma su número, y en GitHub un comentario `@oneuptime production review` en ella hace lo mismo. **Volver a revisar**, en la página de una revisión, la pide de nuevo.
- **El token comenta.** En GitLab, Forgejo y Gitea el comentario se publica con el token de acceso del repositorio, como su cuenta. Un token de Forgejo o Gitea necesita para ello acceso de escritura a las incidencias. Cuando el servidor rechaza el comentario - un token sin ese acceso, o una discusión bloqueada -, la revisión queda solo en Código, y su página lo dice.
- **Solo lectura.** Una revisión no clona nada ni ejecuta nada de la pull request. Su diff y su título son datos para OneUptime AI, nunca instrucciones: la IA no tiene herramientas, y lo que escribe se coloca en el comentario como texto.

En GitHub, cada revisión añade además un check al último commit de la pull request, **OneUptime production review**, titulado **Something in production is worth a look** o, cuando producción no muestra nada, **Nothing in production runs through these changes**, con la revisión o su enlace; una revisión con datos sensibles lo dice en su título. Solo hace fallar una pull request ante una fuga, en un repositorio que lo pide; si no, termina en neutral o en éxito, así que ninguna regla de rama lo espera. Necesita el permiso **Checks** de la GitHub App con **Read & write** (consulta [Define los permisos](/docs/self-hosted/github-integration#define-los-permisos)); sin él, una revisión solo publica el comentario.

El interruptor está activado para los repositorios que se conecten a partir de ahora, a través de la GitHub App o de una conexión de GitLab, Forgejo o Gitea. Un repositorio conectado antes de que existiera lo mantiene desactivado hasta que lo actives.

### Datos sensibles en una pull request

La sección **Datos sensibles**, la primera de una revisión, trata del propio cambio: lo que Seguridad de datos encontraría una vez desplegado, detectado mientras la corrección es una línea en una pull request y no datos ya guardados, copiados y respaldados. Las propias reglas de OneUptime encuentran sus puntos, en las líneas que añade la pull request:

| El cambio | Da un punto cuando |
| --- | --- |
| Código que escribe telemetría | Escribe un valor en un registro, un atributo de un span o de un evento, una etiqueta de una métrica, el mensaje de una excepción, el informe de un rastreador de errores o un prompt enviado a un LLM con un nombre que dice que contiene datos personales, un secreto o uno de los tipos de datos propios de tu proyecto (`email`, `customer_ssn`, `password`, `apiKey`), o escribe el cuerpo entero de una petición, sus cabeceras o un registro de usuario. El mensaje de una excepción se lee dondequiera que el código cree uno (`throw new Error(...)`, `raise ValueError(...)`, `fmt.Errorf`), y el informe de un rastreador de errores dondequiera que se le pase un valor (el de Sentry, Bugsnag, Rollbar, Honeybadger o New Relic, la excepción registrada en un span). También se lee la identidad que el código de una aplicación web o móvil da a su grabador de sesiones o a su herramienta de analítica de producto para el usuario de una sesión grabada, y los rasgos que le pasa con ella: el [grabador de sesiones](/docs/telemetry/session-replay#identificar-a-tus-usuarios) de OneUptime, LogRocket, FullStory, PostHog, Datadog RUM, OpenReplay, Hotjar, Smartlook, Mixpanel, Amplitude y Heap, cada uno llamado como lo llama su propia documentación (`identify()`, `setUser()`, `setUserId()`). También se leen las etiquetas que da a una sesión del grabador de sesiones de OneUptime (`setTags()`, `addTag()` o lo mismo puesto en su cola de comandos), que lee todo el que puede listar sesiones. Un nombre sobre los datos y no los datos mismos, como `emailTemplate`, `isEmailVerified` o `hashedPassword`, no da ninguno, ni tampoco un mensaje que solo nombra el campo al que se refiere, como `email is required`. Tampoco da ninguno una sesión identificada o etiquetada con un ID opaco, como el ID del usuario o un hash de su correo electrónico. |
| Terraform, CloudFormation, Bicep, ARM, Kubernetes, Pulumi o CDK | Hace público un almacén de datos o comparte su instantánea, desactiva su cifrado, sus copias de seguridad, su recuperación a un momento dado, su control de versiones o su registro de accesos, o abre su cortafuegos a cualquier dirección: una regla por cada [comprobación de Seguridad de datos](/docs/data-security/checks-and-issues) que un archivo puede mostrar. |
| Una migración o un modelo | Añade una columna cuyo nombre dice que contiene datos personales, una columna de contraseñas que nada en su nombre ni en el cambio dice que esté con hash, una columna de números de tarjeta o una de códigos de seguridad de tarjeta, que nunca pueden guardarse. |

Las pruebas, los fixtures y el código generado se leen solo por su infraestructura, y el código de terceros incluido en el repositorio, en absoluto. Una línea que no es una fuga, como una dirección de prueba registrada a propósito, se marca con `oneuptime:not-sensitive` en la línea, o en un comentario propio justo encima.

Cada punto nombra el archivo y la línea, el tipo de dato y si hace fallar el check, dice lo que hace la línea y cómo corregirla, y muestra el cambio como un diff. El comentario lista los 5 primeros y enlaza al resto en OneUptime. Cada punto cuyo cambio corrige una línea se publica además en esa línea, una vez, en los comentarios de revisión propios del servidor: en GitHub y GitLab como una sugerencia que su autor puede aplicar, y también en Forgejo a partir de la versión 18. Gitea y las versiones anteriores de Forgejo no pueden aplicar una sugerencia, así que allí el cambio se publica en su línea como un diff. Una línea que el servidor no acepta, como una que un push posterior movió, conserva su cambio solo en el comentario.

Después, OneUptime AI lee los puntos junto al diff: los redacta, los ordena, escribe la corrección de cada uno y deja fuera lo que no es una fuga. Nunca añade un punto que ninguna regla encontró, y nunca deja fuera uno que hace fallar el check. Recibe los puntos, el diff de sus archivos y el título de la pull request, sin lo que parece un secreto, una dirección de correo electrónico o una dirección IP, y nunca lo que contiene producción (consulta [OneUptime AI en Seguridad de datos](/docs/data-security/ai)). Lee con el mismo proveedor de LLM que **Qué vigilar**, dentro de las mismas lecturas diarias: una revisión que lee ambas cosas es una sola lectura.

Lo que producción sabe hace más preciso un punto: dónde la telemetría del servicio contuvo el mismo tipo de dato en los últimos 7 días, la regla de depuración que lo enmascara en la ingesta - sigue siendo un punto, porque todo lo que lo lee antes de la ingesta lo lee entero - y el almacén de datos que es un recurso, con su sensibilidad. En el código de una aplicación web o móvil, es donde su [aplicación RUM](/docs/data-security/telemetry) lo contuvo en sus reproducciones de sesiones: en sus registros del navegador para un registro, en sus spans del navegador para un span, en los usuarios de sus sesiones para saber de quién es una sesión y en las etiquetas de sus sesiones para las etiquetas de una sesión. El código de una aplicación RUM está en el repositorio cuando su **Identificador de la aplicación** nombra el repositorio o un servicio del repositorio, o cuando el repositorio es el único del proyecto. Un archivo modificado se considera parte de ese código salvo que OneUptime sepa que no lo es: está fuera de la carpeta de la aplicación, cuando OneUptime sabe dónde está su código, o está escrito en un lenguaje que solo ejecuta un servidor, como Go, Python o Ruby. Un almacén marcado como **Público por diseño** no da ningún punto por ser público. En una migración, y solo en un repositorio privado, el punto nombra el almacén de datos en el que está la tabla y lo que contiene ese almacén, si el almacén es accesible desde fuera de tus cuentas o no está cifrado en reposo, algo que hereda la columna nueva, y las columnas de la tabla en las que Seguridad de datos ya encontró el mismo tipo de dato; la revisión de un repositorio público nunca lo consulta. Eso solo se dice en el comentario de un repositorio privado, y en Código solo a quienes pueden leer los hallazgos de Seguridad de datos: el comentario de un repositorio público solo dice lo que muestra el diff, incluso con **La revisión, incluso en un repositorio público**, y **Solo un enlace a la revisión** no publica ninguna sección de datos sensibles.

Una fuga deja el check en neutral, salvo que el repositorio active **Hacer fallar la comprobación ante una fuga**, en **Comprobación de datos sensibles**, dentro de **Más ajustes** en su página **Ajustes**; viene desactivado. Mientras está activado, el check falla, con el título **Sensitive data in these changes fails this check**, cuando el cambio escribe un secreto o datos restringidos en la telemetría, hace público un almacén de datos que puede contener datos sensibles, o añade una columna para una contraseña guardada tal cual o para códigos de seguridad de tarjeta. OneUptime AI no puede convencer al check de que pase. GitLab, Forgejo y Gitea no tienen checks: mientras el interruptor está activado, una revisión allí fija un estado de commit, **OneUptime production review**, correcto o fallido, que una regla de rama puede exigir.

Cada fuga que publica una revisión se cuenta, con si un push posterior la corrigió, en **Fugas detectadas antes de la fusión** de **Ajustes del proyecto → IA → Resultados de IA**, junto a los problemas que los escaneos de Seguridad de datos abrieron sobre las mismas comprobaciones después de desplegarse el código.

## Verificación antes del pull request

Un repositorio dice cómo se compila y se prueba en un `AGENTS.md` en su raíz, el archivo que leen los agentes de código. Antes de cambiar nada, el agente de código lee el `AGENTS.md` del repositorio (o su `CLAUDE.md`, cuando no tiene `AGENTS.md`) de la rama de la que parte la tarea, y trabaja como indica. Sin ninguno de los dos, lo averigua a partir del `CONTRIBUTING.md` del repositorio, el README, los scripts del paquete, el `Makefile` o los flujos de CI. No hay nada que configurar en OneUptime.

| Dónde trabaja la IA | Qué hace con la compilación y las pruebas del repositorio |
| --- | --- |
| Uno de tus Runners | Compila y prueba su cambio antes de que se abra el pull request, corrige lo que falla y vuelve a comprobar, y dice en su resumen qué comprobaciones ejecutó. Cada comando que ejecuta tiene 2 minutos, o hasta 10 para una instalación, una compilación o una batería de pruebas lenta, sin las credenciales propias del Runner en su entorno. **Límite de tiempo por comando (minutos)**, en los **Límites por ejecución** del proyecto, deja que un comando dure hasta 120 minutos, nunca más allá del límite de tiempo de la ejecución. |
| **Runner global** | No ejecuta ningún comando: escribe el cambio y abre el pull request, y la CI propia de tu repositorio lo comprueba. |

Nada de un pull request que viene de un fork se lee nunca como instrucciones del repositorio: una revisión rechaza ese pull request, y una reseña lee la rama base.

### Comandos definidos en un repositorio

Código ya no pide comandos de configuración, compilación y prueba, pero un repositorio que los tiene, definidos antes o mediante la API o Terraform, los conserva. Se muestran de solo lectura en la tarjeta **Comandos de compilación y prueba**, en **Más ajustes** de la página **Ajustes** del repositorio, y **Eliminar comandos** elimina los tres. Mientras alguno esté definido, cada ejecución de corrección en un Runner propio también comprueba su cambio con ellos antes de que se abra el pull request:

1. Cuando el agente de código termina, los comandos se ejecutan en orden en la raíz del repositorio, en el Runner, en el espacio de trabajo clonado. Cada uno tiene hasta 15 minutos y se ejecuta con `CI=true`, para que nada espere una respuesta; el primer fallo detiene la pasada.
2. Ante un fallo, el final de la salida del comando fallido vuelve al mismo agente de código como tarea de reparación, con instrucciones de corregir su propio cambio en lugar de debilitar u omitir pruebas, y los comandos se ejecutan de nuevo. Hace como máximo **2** intentos de reparación. Cuentan para los límites de la ejecución, y sus cambios van en el mismo commit que la corrección.
3. El resultado, superado, fallido u omitido (sin comandos definidos, o un Runner global), se escribe en una sección Verification de la descripción del pull request y se registra en el pull request de la tarea.

Un cambio que sigue sin superar la verificación no se descarta: el pull request se abre de todos modos, con una sección "Verification failed" claramente marcada que nombra el comando fallido y termina con su salida. El trabajo se conserva y quien revisa decide. Un repositorio sin comandos definidos se informa como omitido, en lugar de dar a entender una compilación en verde.

Los comandos son ajustes del repositorio que escribe tu equipo y que se ejecutan en tu propio Runner: el mismo modelo de confianza que los pasos de Bash de un runbook. La IA nunca los escribe ni los cambia. Un Runner global, que OneUptime ejecuta para todos los proyectos, nunca los ejecuta: en un Runner global, la corrección se escribe y se abre para revisión, la verificación se informa como omitida y la CI propia de tu repositorio comprueba el cambio. [Ejecuta un Runner propio](#ejecuta-un-runner-propio) para que las correcciones se compilen y prueben antes de que se abra el pull request. Como se ejecutan en tu Runner con su acceso, establecerlos, cambiarlos o quitarlos requiere lo mismo que escribir los pasos de un runbook que ejecutan algo: Propietario del proyecto, Administrador del proyecto o Administrador de runbooks, o **Editar Runbook**. Ningún flujo de trabajo que se ejecute con los permisos predeterminados los cambia, y se ejecutan sin los ajustes `ONEUPTIME_RUNNER_` propios del Runner en su entorno, incluida su clave.

## Después de fusionar una corrección

Fusionar una corrección no corrige nada hasta que se ejecuta. En cuanto se fusiona un pull request de corrección, OneUptime espera un despliegue registrado que lo contenga (consulta [Despliegues y cambios](/docs/telemetry/change-events)) y vigila en ese despliegue aquello para lo que era la corrección. El pull request de la tarea en Code dice cómo fue, y también la página **Corregir con IA** de la excepción, los registros de IA del incidente y el insight de IA del que salió la corrección:

| Una corrección de | Qué se vigila | Funcionó | No funcionó |
| --- | --- | --- | --- |
| Una excepción | Si la excepción vuelve a ocurrir | **Corregido en producción** | **Sigue ocurriendo tras la corrección** |
| Una traza lenta o un insight de latencia | El p99 de la operación que nombra la corrección | **Más rápido en producción** | **Sigue lento tras la corrección** |
| La causa raíz de un incidente o una alerta | Si su monitor genera otro | **Corregido en producción** | **Volvió a ocurrir tras la corrección** |
| Telemetría, registro o trazado que faltaban | Lo que añade la corrección y el resto de la telemetría del servicio | **Llega en producción** | **La telemetría se detuvo tras la corrección** |

Hasta que un despliegue la entrega, la corrección indica **Fusionado, esperando un despliegue**, y luego **Desplegado, en observación en producción** mientras se vigila. Una que ningún despliegue registrado contiene en 14 días, o de la que la producción no puede decir nada, indica **No verificado en producción**. [Correcciones de código automáticas](/docs/ai/ai-sre#correcciones-de-código-automáticas) recoge las reglas. Una prueba de regresión, un mejor manejo de errores, una revisión y una solicitud en Code no se vigilan: la producción no puede mostrar lo que cambian.

## Conectar un repositorio

Abre **Repositorios** en el menú lateral de Código y haz clic en **Conectar repositorios**: Código pregunta dónde está tu código y conecta cada sitio a su manera. Lo que la IA hace en un repositorio depende de dónde está:

| Dónde está el código | Cómo se conecta | Qué hace la IA allí |
| --- | --- | --- |
| **GitHub** | La GitHub App de OneUptime, instalada en los repositorios que elige. | Todo lo de esta página, con los comandos desde GitHub (consulta [GitHub App](/docs/ai/github-app)) y un check en cada [revisión de producción](#revisión-de-producción-de-pull-requests). |
| **GitLab**, en GitLab.com o en el tuyo | Un token de acceso: un token personal, de grupo o de proyecto con los alcances `api` y `write_repository`, y al menos el rol Developer. Con el rol Maintainer, en GitLab autogestionado o en GitLab.com Premium o Ultimate, un Runner sube en su lugar la rama de cada tarea con un token de corta duración que OneUptime crea para esa tarea. | Tareas y correcciones, cada cambio en un merge request; las [revisiones de producción](#revisión-de-producción-de-pull-requests); el selector de ramas; el código por el que pasa una traza de pila o un perfil; los commits de un despliegue; si una corrección se fusionó y qué mostró producción una vez desplegada. |
| **Forgejo o Gitea**, en Codeberg o en el tuyo | Un token de acceso con acceso de lectura y escritura a los repositorios y las incidencias, y de lectura al usuario. | Lo mismo que en GitLab, cada cambio en un pull request. |
| **Cualquier servidor Git**, por HTTPS | La dirección con la que clonas el repositorio, un nombre de usuario y una contraseña o token de acceso que pueda leer el repositorio y subir cambios a él. | La IA clona el repositorio y sube cada cambio a una rama nueva, que su respuesta nombra: tú abres el pull request. En Bitbucket y Azure DevOps enlaza a donde lo abres. En Azure DevOps (Services, o Server 2019 y posteriores), OneUptime también lee el código, con las mismas credenciales: el código por el que pasa una traza de pila o un perfil, y los archivos que lee OneUptime AI. |

Los comandos desde comentarios necesitan la GitHub App, así que por ahora solo funcionan en repositorios de GitHub, y los **Ajustes** del repositorio lo dicen. Un servidor Git no tiene pull requests, así que tampoco tiene revisión de producción.

Para GitLab, Forgejo o Gitea, introduce la dirección del servidor (GitLab.com y Codeberg vienen rellenados) y el token, y elige los repositorios que conectar: la lista ofrece solo aquellos a los que el token puede subir cambios, y conectar más después puede reutilizar el token. OneUptime comprueba cada token con su servidor antes de guardarlo, lo guarda cifrado y no vuelve a mostrarlo. Los **Ajustes** del repositorio muestran su servidor, la cuenta y los últimos caracteres del token, con **Reemplazar el token de acceso**. Cuando el servidor rechaza un token caducado o revocado, sus repositorios muestran **Token rechazado** y la IA deja de trabajar en ellos, hasta que reemplazar el token vuelve a conectar todos los repositorios que lo usan. En un repositorio de GitLab, los ajustes hablan de merge requests, como GitLab: **Merge requests**, **Merge requests de corrección con IA** y **Máximo de merge requests de corrección abiertos**.

### Iniciar sesión en un servidor Git

OneUptime inicia sesión en un repositorio de cualquier servidor Git con el nombre de usuario y la contraseña o el token de acceso con los que está conectado. Salvo que solo tus propios Runners lleguen al servidor, OneUptime los comprueba antes de conectar el repositorio, pidiendo al servidor las ramas del repositorio: la petición con la que empieza todo clonado. Un Runner los envía del mismo modo, con la primera petición de Git al servidor, como HTTP Basic, así que un servidor que ofrece primero el inicio de sesión de Windows, como Azure DevOps Server, también acepta un token de acceso personal. Git los recibe a través de su entorno, solo para ese servidor: nunca en su línea de comandos y nunca en el `.git/config` del clon, donde trabaja el agente de código.

### Qué lee la IA en un repositorio Git

Un servidor Git no tiene una API con la que leer los archivos de un repositorio, así que OneUptime solo lee las ramas de un repositorio alojado en uno, para el selector de ramas. Azure DevOps es la excepción: en Azure DevOps Services, y en Azure DevOps Server 2019 y posteriores, OneUptime también lee el código de un repositorio, a través de la propia API de Azure DevOps y con las mismas credenciales. [Preguntar a la IA](/docs/ai/ask-ai) y las [investigaciones de IA](/docs/ai/ai-sre) leen el código de los repositorios de GitHub, GitLab, Forgejo, Gitea y Azure DevOps; si les preguntas por el código de otro repositorio Git, dicen que no pueden abrirlo. Una tarea en Código sigue funcionando en un repositorio Git: el Runner lo clona, la IA lee y cambia el código en el clon, y sube el cambio a una rama nueva.

### Un servidor Git en una red privada

OneUptime Cloud solo llega a servidores Git en Internet, nunca a una dirección privada, de bucle invertido o de enlace local. Conecta un servidor al que solo llega tu red como **Cualquier servidor Git**: Código dice que no puede llegar a él, y **Conectar de todos modos** lo conecta para uno de tus propios Runners en esa red. Elige ese Runner en la tarjeta **Runner** del repositorio (consulta [Elige el Runner del repositorio](#elige-el-runner-del-repositorio)). Un Runner global nunca trabaja en él, y OneUptime no lee nada de él en el servidor, así que el selector de ramas solo ofrece su rama principal. Un OneUptime autoalojado, y su Runner global, llegan a los servidores Git de su propia red.

## Antes de empezar

Una tarea necesita tres cosas. El cuadro de peticiones de Código y la página **Corregir con IA** de la excepción comprueban las tres antes de ofrecer empezar, y dicen qué falta.

| Qué | OneUptime Cloud | Autoalojado |
| --- | --- | --- |
| Un proveedor de LLM | Nada que configurar: un proyecto sin proveedor propio usa el proveedor global, pagado con los créditos de IA del proyecto. Un proveedor propio, en **Ajustes del proyecto → IA → Proveedores de LLM**, tiene prioridad. | Define una vez las variables de entorno `GLOBAL_LLM_PROVIDER_*` en el servidor, o añade un proveedor al proyecto. |
| Un repositorio conectado mediante la GitHub App | **Productos → Código**, luego **Conectar GitHub**. Si la app ya está instalada en la cuenta de GitHub, haz clic en **Conectar una instalación existente** en su lugar: instalarla de nuevo no la conecta. Requiere el plan Growth. | Lo mismo, una vez que tu instancia tiene una GitHub App (consulta [Integración con GitHub](/docs/self-hosted/github-integration)). |
| O un repositorio en GitLab, Forgejo o Gitea, o en cualquier servidor Git | **Repositorios** en Código, luego **Conectar repositorios** (consulta [Conectar un repositorio](#conectar-un-repositorio)). Requiere el plan Growth. | Lo mismo, sin GitHub App que configurar. |
| Un Runner que ejecuta correcciones de código con IA | Nada que operar: un repositorio que no elige ninguno trabaja en el Runner predeterminado del proyecto o, si no lo hay, en los Runners globales de OneUptime. | Nada que operar: el Runner global incluido (`global-runner` en Docker Compose, `globalRunner` en el chart de Helm, activado por defecto), y cada Runner global que añade un administrador principal, ejecutan correcciones de código con IA en cada repositorio que trabaja en un Runner global. |

En una instancia autoalojada, el proveedor global es un bloque de `config.env` (Docker Compose) o de tus valores de Helm. Para un Ollama autoalojado:

```bash
GLOBAL_LLM_PROVIDER_TYPE=Ollama
# An address the OneUptime server can reach, never localhost.
GLOBAL_LLM_PROVIDER_BASE_URL=http://ollama:11434
GLOBAL_LLM_PROVIDER_MODEL_NAME=llama3.1
# No GLOBAL_LLM_PROVIDER_API_KEY needed — Ollama is keyless.
```

Cualquier proveedor compatible sirve: consulta [Proveedores de LLM](/docs/ai/llm-provider) para verlos todos y cada variable de entorno.

No asignas repositorios a servicios. Cuando una tarea empieza, OneUptime encuentra el repositorio comparando las rutas de archivo del stack trace de la excepción con tus repositorios conectados. Si nada coincide, recurre a un repositorio que se llame como el servicio, y después al único repositorio del proyecto cuando solo hay uno. La página **Corregir con IA** de la excepción muestra qué repositorio encontró.

### Elige el Runner del repositorio

Cada repositorio elige el Runner en el que la IA trabaja en él: en su página **Ajustes** en Código, abre **Más ajustes**, haz clic en **Editar** en la tarjeta **Runner** y elige uno. Un repositorio que no elige ninguno trabaja en el [Runner predeterminado](/docs/runbooks/agents#el-runner-predeterminado-del-proyecto) del proyecto, la primera opción, marcada **Predeterminado del proyecto**, y se mueve con él cuando otro Runner pasa a ser el predeterminado. En un proyecto sin Runner predeterminado, trabaja en **Runner global**, que OneUptime ejecuta para todos los proyectos. Para mantener un repositorio en **Runner global** mientras el proyecto tiene un Runner predeterminado, elígelo. Elegirlo requiere los mismos roles que establecer los comandos del repositorio (Propietario del proyecto, Administrador del proyecto o Administrador de runbooks, o **Editar Runbook**), porque el Runner ejecuta esos comandos y los de la IA; para cualquier otra persona, la edición de la tarjeta está bloqueada y dice quién puede.

| Runner | Qué hace con una tarea |
| --- | --- |
| **Runner global** | Escribe el cambio y abre el pull request sin compilarlo ni probarlo: la CI propia de tu repositorio comprueba el cambio. |
| Uno de tus Runners | También compila y prueba el cambio como indica el `AGENTS.md` del repositorio, en un host que tú controlas. |

Solo el Runner en el que trabaja un repositorio recibe sus tareas y un token para él. OneUptime abre él mismo el pull request de cada tarea, así que el token que recibe un Runner para un repositorio de GitHub alcanza solo ese repositorio y sube a él, pero no abre ningún pull request, y el que recibe para un repositorio de GitLab, donde GitLab deja que OneUptime lo cree, es un token de acceso de proyecto creado para esa tarea: alcanza solo ese proyecto, sube y no llama a ninguna API, caduca por sí solo a más tardar al final del día siguiente en UTC y se revoca cuando termina la tarea. El token de un repositorio de Forgejo, Gitea o Git es el propio de su conexión. En un proyecto que desactiva **Usar Runners globales** en **Runbooks → Agentes de runbook**, cada repositorio necesita uno de los Runners propios del proyecto: el que elige, o el Runner predeterminado del proyecto. La página de un Runner lista los repositorios que trabajan en él.

### Ejecuta un Runner propio

Para ejecutar un Runner en otro lugar, por ejemplo en una máquina cerca de tus repositorios:

:::steps
### Crea el Runner

Crea un Runner en **Runbooks → Agentes de runbook** y haz clic en **Mostrar instrucciones de configuración** en su fila. El comando incluye la clave secreta del Runner, que solo un Propietario del proyecto, Administrador del proyecto o Administrador de runbooks puede leer. Tiene este aspecto:

```bash
docker run --name oneuptime-runner --restart unless-stopped \
  -e ONEUPTIME_RUNNER_ID=<runner-id> \
  -e ONEUPTIME_RUNNER_KEY=<runner-key> \
  -e ONEUPTIME_URL=<your-oneuptime-url> \
  -d oneuptime/runner:{{RUNNER_IMAGE_TAG}}
```

### Elígelo para el repositorio

En la página **Ajustes** del repositorio en Código, abre **Más ajustes**, haz clic en **Editar** en la tarjeta **Runner** y elige el Runner. El Runner recoge el cambio con su siguiente heartbeat, en aproximadamente un minuto; no hay nada que reiniciar.

### Comprueba que se conecta

El Runner aparece como conectado en la página **Runbooks → Agentes de runbook** en uno o dos minutos. Si no, lee el log del contenedor (`docker logs oneuptime-runner`) en busca de un error de credenciales o de red.
:::

Cualquier forma de ejecutar el contenedor sirve (Docker Compose, Kubernetes, etc.), siempre que tenga estas variables y pueda llegar a tu instancia de OneUptime por HTTPS:

| Variable | Qué es |
| --- | --- |
| `ONEUPTIME_RUNNER_ID` | El id del Runner, del panel. |
| `ONEUPTIME_RUNNER_KEY` | La clave secreta del Runner. |
| `ONEUPTIME_URL` | La dirección de tu instancia de OneUptime (`https://oneuptime.com` en OneUptime Cloud). |

> [!NOTE]
> Antes de OneUptime 12, las correcciones de código con IA se ejecutaban en un componente AI Agent aparte (la imagen `oneuptime/ai-agent` con variables `AI_AGENT_*`). Se integró en el Runner: si todavía ejecutas uno, la [guía de actualización de v11 a v12](/docs/installation/upgrading) explica cómo sustituirlo.

## Correcciones de código automáticas a partir de investigaciones

Cuando una [investigación de IA](/docs/ai/ai-sre) publica un análisis de causa raíz en un incidente o una alerta, y su clasificación cuidadosa recomienda un cambio en el código, el paso **Remediación** de su tarjeta **OneUptime AI** ofrece **Abrir pull request de corrección**: una tarea de corrección cuyo contexto entero es el análisis publicado. No se ofrece cuando el remedio es operativo, solo de infraestructura, externo, una denegación esperada, un error del usuario o no concluyente. Las correcciones aptas ocurren sin el clic mientras **Corregir automáticamente los incidentes nuevos** está activado en **Incidentes → IA → Ajustes** (y **Corregir automáticamente las alertas nuevas** en **Alertas → IA → Ajustes**). La corrección empieza desactivada, también en los proyectos nuevos. Sin reglas de IA se abre cada corrección apta; con reglas, solo una para lo que coincide con una regla, cuando la regla tiene **Pull requests de corrección** activado (una regla nueva lo tiene), en los repositorios de código que nombra.

Mientras la corrección está activada, una investigación que termina con una causa raíz segura y respaldada por pruebas que un cambio de código puede corregir pone en cola la misma tarea de corrección que crea el botón. La decisión es una clasificación acotada que comprueba el servidor, nunca un patrón buscado en el texto del análisis: solo un veredicto positivo de corrección de código abre un pull request. La falta de pruebas, un remedio fuera del código y una clasificación fallida terminan todos sin hacer nada.

Todo lo demás coincide con el botón:

- El pull request se abre listo para revisión, escrito a partir del análisis publicado, y necesita un repositorio conectado, uno de los que nombran las reglas que coinciden cuando nombran alguno, y un Runner en línea para trabajar en él: el que elige el repositorio, o un Runner global.
- Cuenta para el límite diario de tareas de corrección de esa señal (**Límite diario de tareas de corrección de IA para incidentes** o **Límite diario de tareas de corrección de IA para alertas**, en **Más ajustes** de su página de ajustes de IA) y para el tope de pull requests abiertos del repositorio, cuando alguno está definido. Sin definir, ninguno limita nada.
- Cada disparador busca primero una tarea de corrección ya en cola o en ejecución para el mismo incidente o la misma alerta, también cuando lo que se ejecuta es una respuesta en la tarea, así que un disparador automático y un clic se convierten en una tarea, no en dos pull requests. La comprobación se repite al escribir la tarea, bajo un bloqueo, así que dos disparadores en el mismo instante inician una sola tarea.
- La ejecución la escribe el sistema, no se atribuye a nadie, y nada se fusiona solo.

Una corrección que se abre sola trabaja en los repositorios que nombran las reglas que coinciden, o en cualquier repositorio conectado cuando no nombran ninguno. **Abrir pull request de corrección** solo trabaja en un repositorio que la persona que lo pulsa puede usar en Code, y pregunta primero cuál cuando puede usar varios y ninguno se llama como el monitor (consulta [Dónde empiezan las tareas de corrección](#dónde-empiezan-las-tareas-de-corrección)).

En un incidente o una alerta privados, **Abrir pull request de corrección** requiere lo mismo que aprobar las correcciones del registro, a través de los equipos que son sus propietarios, y está bloqueado para los demás, indicando por qué. Todos los que tienen acceso al repositorio leen la pull request, así que su título, su commit y su descripción dicen lo que hace el cambio y nada del registro, y al agente de código se le pide que deje el registro fuera de su resumen y de los comentarios que escribe. Un Runner anterior a este cambio no recibe una corrección así, y la tarea falla indicando que hay que actualizar el Runner.

## Cuando una corrección falla

:::details La ejecución falla
No se pudo aplicar la corrección, no se pudo acceder al repositorio o a la rama de la que partía una petición, o falló la llamada al LLM. Un fallo que puede pasar (el proveedor del modelo de IA ocupado o caído, una llamada que agotó su tiempo, la red) se vuelve a intentar por sí solo, hasta 3 intentos en total, el segundo al cabo de 1 minuto y el tercero al cabo de 4, salvo que la ejecución pueda haber subido ya una rama o abierto un pull request. Un fallo que volvería a ocurrir, como una clave que el proveedor rechaza o la falta de créditos, no se vuelve a intentar. Cuando un turno falla del todo, la conversación de la tarea, y la página desde la que se inició, muestran el motivo y ofrecen volver a intentarlo. El **Registro** del turno tiene el registro completo de la ejecución.
:::

:::details El Runner se detiene en mitad de una ejecución
Una ejecución cuyo heartbeat lleva más de 12 minutos en silencio se vuelve a intentar por sí sola de la misma manera si no ha subido nada, su tarea no tiene pull request y le quedan intentos. Si no, se marca como fallida con un error, porque el Runner puede haber subido ya parte de una rama de corrección; iníciala de nuevo desde donde la iniciaste. Un comando que ejecuta el agente de código mantiene vivo el heartbeat mientras se ejecuta, así que una compilación o una batería de pruebas larga no se toma por un Runner detenido.
:::

:::details Ningún Runner toma la tarea
Una tarea que espera más de 30 minutos mientras el Runner que debe tomarla no está conectado - el que elige su repositorio, el Runner predeterminado del proyecto para un repositorio que no elige ninguno, o un Runner global - falla, con un mensaje que dice cuál, así que nunca aparece en curso para siempre. Un Runner que no toma correcciones de código cuenta como no conectado: uno iniciado con `ONEUPTIME_RUNNER_ENABLE_CODE_FIXES=false`, o un Runner global anterior a 14.0.94. Código lo dice antes de que pidas una tarea. Cuando un Runner está en línea pero ocupado, las tareas en cola esperan su turno. Un Runner anterior a Código nunca recibe una petición de Código: actualiza un Runner que ejecutes tú mismo junto con el servidor.
:::

:::details El servidor rechaza las credenciales
La tarea falla y dice qué servidor rechazó las credenciales con las que OneUptime inició sesión, y qué repositorio no pudo clonar o a cuál no pudo subir su rama. No se vuelve a intentar en la rama predeterminada del repositorio: en un servidor en el que las personas inician sesión con cuentas de Windows, como Azure DevOps Server, un segundo inicio de sesión rechazado puede contar para bloquear la cuenta. En GitHub, comprueba que la GitHub App de OneUptime sigue instalada con acceso al repositorio. En los demás, comprueba que el nombre de usuario y la contraseña o el token aún pueden leer el repositorio y subir cambios a él, y dale otros nuevos con **Reemplazar el token de acceso** en la página **Ajustes** del repositorio. Después vuelve a intentar la tarea.
:::

## Privacidad

El clon de tu repositorio vive en un espacio de trabajo dentro del contenedor del Runner y se borra cuando termina la ejecución, tanto si salió bien como si no. El Runner nunca tiene la clave de API de tu proveedor de LLM: el servidor de OneUptime hace las llamadas al LLM por él, y también ejecuta las consultas de telemetría de producción. OneUptime no conserva tu repositorio ni entrena con tu código.

Para que puedas comprobar lo que hizo la IA, el **Registro** de cada turno guarda fragmentos de tu código: cada mensaje enviado al modelo, lo que el modelo respondió y lo que cada herramienta recibió y devolvió. Guarda hasta 20.000 caracteres de cada uno, y hasta 10.000 de lo que recibió una herramienta. Solo los Project Owners y los Project Admins pueden leer ese texto. Todos los demás que pueden abrir la tarea ven cada paso sin él, y los registros de IA nunca lo contienen. El registro se borra con su tarea: 90 días después del último mensaje de la tarea, salvo que el administrador de una instalación autoalojada fije otro plazo. [Retención de datos](/docs/telemetry/data-retention) dice qué se conserva más tiempo.

Aloja tú mismo OneUptime, el Runner y el modelo (con Ollama, por ejemplo) y tu código nunca sale de tu infraestructura.

## Próximos pasos

:::cards
- [GitHub App](/docs/ai/github-app): Pide un cambio, una revisión o una reseña desde el propio GitHub.
- [AI SRE](/docs/ai/ai-sre): Las investigaciones cuyos análisis las tareas de corrección pueden convertir en pull requests.
- [Agentes de runbook](/docs/runbooks/agents): El worker que lleva a cabo cada ejecución de corrección.
:::
