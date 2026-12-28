# Excepciones

El seguimiento de excepciones recoge los errores que lanza su código y agrupa cada ocurrencia del mismo error en una sola excepción, con su stack trace, su tendencia y las solicitudes en las que ocurrió. Revíselas como una lista de tareas: corrija, resuelva o archive el ruido, y deje que la IA abra un pull request para las que sabe corregir.

:::cards
- [De dónde vienen las excepciones](#de-dónde-vienen-las-excepciones): Spans y registros que sus servicios ya envían.
- [Revisar la lista](#revisar-la-lista): Lo no resuelto primero, el ruido oculto.
- [La página de una excepción](#la-página-de-una-excepción): Stack trace, ocurrencias y contexto.
- [Corregirla con IA](#corregirla-con-ia): Un pull request con la corrección, o una prueba de regresión.
- [Encontrar y corregir excepciones nuevas o en aumento con IA](#encontrar-y-corregir-excepciones-nuevas-o-en-aumento-con-ia): Pull requests para las excepciones que encuentra OneUptime.
:::

## De dónde vienen las excepciones

No envía las excepciones por separado. OneUptime las encuentra en la telemetría que sus servicios ya envían:

- un evento de excepción en un span, que es lo que escribe `recordException()` de OpenTelemetry;
- un registro con los atributos `exception.type`, `exception.message` o `exception.stacktrace`;
- un registro de gravedad Error o Fatal cuyo mensaje contiene un stack trace, cuando el registro no se escribió dentro de un span (el span ya la informa).

Cada ocurrencia se agrupa con las anteriores del mismo error en una sola excepción:

```mermaid title="Cómo se une una ocurrencia a su excepción"
flowchart TB
    span["Evento de excepción<br/>en un span"] --> fp["Huella: servicio,<br/>tipo, mensaje, pila"]
    log["Registro de error con<br/>un stack trace"] --> fp
    fp --> seen{"¿Ya vista?"}
    seen -->|"No"| new["Excepción nueva,<br/>sin resolver"]
    seen -->|"Sí"| count["Contada otra vez;<br/>reabierta si resuelta"]
```

- **Una excepción por servicio y error.** La huella se calcula a partir del servicio, el tipo de excepción, el mensaje y el stack trace. Antes se quitan los valores que cambian de una llamada a otra: UUID y otros identificadores, marcas de tiempo, direcciones IP y de correo, y números de siete o más dígitos. Así, `Order id=1042 not found` y `Order id=2077 not found` son una sola excepción. Una excepción nueva se agrupa en cambio por su tipo y por las funciones y archivos de su propio código en su stack trace: se dejan fuera los números de línea, los frames de bibliotecas y el mensaje, así que las variantes lanzadas desde el mismo código son una sola excepción. Sin stack trace, la agrupa su mensaje, como arriba, quitando también los números de tarjeta escritos en grupos, los números de la Seguridad Social estadounidense y los números de teléfono, incluidos los internacionales, así que `Invalid SSN 123-45-6789 on file` e `Invalid SSN 987-65-4321 on file` son una sola excepción, igual que `call +44 20 7946 0958 failed` y `call +49 30 123456 failed`. Las excepciones registradas antes de esta agrupación conservan la suya.
- **Una ocurrencia nueva reabre una excepción resuelta.** Si vuelve a ocurrir después de resolverla, la corrección no funcionó, y la excepción se marca como **Regresión**. Una ocurrencia anterior a la resolución que llega tarde a OneUptime no la reabre.
- **Una excepción archivada sigue archivada.** Sus nuevas ocurrencias se siguen contando, pero dejan de notificar.

> [!TIP]
> Para mantener un error esperado fuera del seguimiento de excepciones, como una entrada no válida que su servicio rechazó, ponga el atributo `error.class` a `user-error` o `expected-denial` en el evento de excepción del span. OneUptime no registra entonces ninguna excepción para él.

## Antes de empezar

- **Spans o registros que llegan.** Instrumente sus servicios con [OpenTelemetry](/docs/telemetry/open-telemetry). La pestaña **Guía de configuración** muestra el código para su lenguaje.
- **Un rol que pueda leer telemetría.** Propietario del proyecto, Administrador del proyecto, Miembro del proyecto, Visor, Administrador de telemetría, Miembro de telemetría o Visor de telemetría, o un rol personalizado con el permiso Read Exceptions. Resolver y archivar requiere Propietario del proyecto o Administrador del proyecto, o el permiso Edit Exceptions.

## Revisar la lista

:::steps
### Abrir Excepciones

Vaya a **Productos → Observabilidad → Excepciones**. La insignia de la pestaña **Excepciones** cuenta los problemas sin resolver, y la lista se abre con las excepciones **Sin resolver**.

### Elegir un estado

Cambie entre **Sin resolver**, **Resuelto**, **Archivado** y **Todos**. El gráfico de encima de la lista muestra cuántas ocurrencias fueron **No controlado** y cuántas **Gestionado** a lo largo del tiempo. Una fila marcada como **Regresión** volvió después de resolverse, y una marcada como **Nuevo** se vio por primera vez en las últimas 24 horas.

Cada fila muestra también a cuántos usuarios afectó la excepción en el intervalo elegido y un pequeño gráfico de sus ocurrencias en ese intervalo. Una ocurrencia nombra a su usuario con el atributo `user.id`, `enduser.id` o `enduser.pseudo.id`, en el evento de la excepción, en su span o registro de log, o en su recurso; las ocurrencias que no nombran a ningún usuario no se cuentan. Un ID de usuario que ocultó una regla de depuración nunca se cuenta como usuario. Un ID convertido en hash cuenta igualmente una vez, como usuario oculto; las ocurrencias cuyo ID se ocultó o enmascaró cuentan como eventos con un usuario oculto, porque no se pueden distinguir.

### Elegir qué cuenta como problema

**Problemas**, el predeterminado, oculta los errores de usuario y las denegaciones esperadas, para que la lista muestre lo que necesita una corrección. **Errores de usuario** muestra solo esos, y **Todos** muestra cada excepción.

### Buscar y filtrar

Escriba una consulta como `type:TypeError env:production`, consulte [Sintaxis de búsqueda](/docs/telemetry/search-syntax#excepciones), o haga clic en un valor de la barra lateral **Filtros**: un servicio, un host u otro recurso, un **Tipo de excepción**, un **Entorno** o una **Clase de error**. Haga clic en el signo menos junto a un valor para excluir esas excepciones. **Asignadas a mí** muestra solo las excepciones asignadas a usted, y el menú de orden ordena la lista por **Visto por última vez**, **Visto por primera vez** o **Más eventos**.

**Vistas guardadas** conserva la lista con un nombre, para todos en el proyecto: la búsqueda, los filtros, el intervalo de tiempo, el estado, lo que cuenta como un problema, **Asignadas a mí**, el orden y el tamaño de página. Una vista con **Asignadas a mí** muestra a cada persona las excepciones asignadas a ella, y **Quitar vista** devuelve la lista a como se abre por primera vez. La dirección de la página nombra la vista que eligió, así que un enlace que comparta la abre. Por lo demás, las vistas guardadas funcionan como en el [Explorador de registros](/docs/telemetry/logs-explorer#guardar-una-vista).

### Abrir una excepción

Haga clic en una fila para abrir la página de la excepción.
:::

## La página de una excepción

Cada página de una excepción se abre bajo la misma cabecera: su tipo y su mensaje, su estado, si se gestionó, su clase de error y su entorno, y sus datos clave: cuántas veces ocurrió, cuándo se vio por primera y por última vez, su servicio y a quién está asignada. En todas las páginas salvo **Ajustes**, que tiene botones propios, **Resolver** y **Archivar** están a su lado, y el menú ⋯ junto a ellos contiene **Resolver en la próxima versión** y **Crear monitor**.

El menú lateral de la página agrupa lo que hace con una excepción:

| Página | Qué muestra |
| --- | --- |
| **Vista general** | **Dónde ocurrió**: la línea de su código desde la que se lanzó. Su tendencia en el tiempo y su última ocurrencia: la versión, el entorno, la huella, el span, la traza y la sesión de usuario. Arriba, la explicación de OneUptime AI de lo que pasó, cuando la IA está activada. |
| **Stack trace** | Los frames de la pila. Para código de navegador, los archivos y líneas originales, una vez que suba los [Source maps](/docs/telemetry/source-maps) de la versión. |
| **Ocurrencias** | Cada ocurrencia, con su hora, su mensaje y la traza en la que ocurrió. |
| **Contexto** | Los atributos de la última ocurrencia, su grabación de sesión cuando la hay, y los pasos que llevaron a ella. |
| **Registros** | Los registros escritos alrededor de la última ocurrencia. |
| **Corregir con IA** | Una tarea de IA que corrige la excepción con un pull request, y las demás, plegadas debajo. |
| **Ajustes** | Resolver o archivar la excepción. Está en **Gestionar**, que empieza contraído. |
| **Registros de auditoría** | Quién resolvió, archivó, asignó o fusionó la excepción, y cuándo. También está en **Gestionar**. |

**Dónde ocurrió** muestra el primer frame de su propio código, el lugar más probable donde se lanzó el error: su archivo y su línea originales una vez que un source map los resolvió, el código que lo rodea cuando el source map lo incluía, y hasta tres frames de su código que lo llamaron. Sin ningún frame en su propio código, la tarjeta muestra el frame más interno del stack trace. **Ver el stack trace completo** abre todos los frames en la página **Stack trace**. Cuando la última ocurrencia no registró frames estructurados, la tarjeta muestra las primeras líneas del stack trace tal cual (las últimas líneas de un traceback de Python, donde está el error), y una excepción sin stack trace no tiene tarjeta.

## Resolver, reabrir y archivar

Los botones de la parte superior de la página de la excepción y el menú ⋯ junto a ellos, su página **Ajustes** y el menú ⋯ de su fila en la lista cambian su estado:

| Acción | Cuándo usarla | Qué pasa después |
| --- | --- | --- |
| **Resolver** | Desplegó la corrección. | Sale de la lista **Sin resolver**. Una ocurrencia nueva la reabre. |
| **Resolver en la próxima versión** | La corrección sale en su próxima versión. | Sale de la lista **Sin resolver**. Las ocurrencias de la versión en la que se vio por última vez no la reabren, y una de cualquier otra versión sí. |
| **Reabrir** | La corrección no funcionó. | Vuelve a estar sin resolver. |
| **Archivar** | Es ruido que no piensa corregir. | Sale de la lista. Las ocurrencias nuevas se cuentan pero dejan de notificar. |
| **Desarchivar** | Quiere volver a saber de ella. | Vuelve a la lista que le corresponde. |

**Resolver en la próxima versión** está en el menú ⋯ de la parte superior de la página de la excepción, en el menú ⋯ de la fila, en **Acciones masivas** y en **Ajustes**, mientras las ocurrencias de la excepción indiquen su versión: el atributo de recurso `service.version`.

**Ajustes** muestra quién resolvió o archivó la excepción por última vez, y cuándo. Sus botones dicen **Marcar como resuelto** o **Marcar como no resuelto**, y **Archivar** o **Desarchivar**.

Para cambiar varias a la vez, marque sus filas en la lista, o la casilla sobre las filas para todas las excepciones de la página, y use las mismas acciones en **Acciones masivas**. Cuando todas las excepciones de la página están marcadas, la barra sobre las filas ofrece seleccionar todas las excepciones que coinciden con la búsqueda y los filtros de la lista, en todas las páginas, hasta 10.000 a la vez; una acción pregunta entonces antes de cambiarlas. El resultado indica qué excepciones cambió, cuáles dejó como estaban y por qué.

**Asignar**, bajo **Responsable** en la cabecera de la excepción, se la da a una persona o a un equipo; haga clic en su nombre para dársela a otra persona, y en la × de al lado para desasignarla. Cada fila muestra a quién pertenece, su menú ⋯ ofrece **Asignarme**, y **Asignar a…** en **Acciones masivas** asigna varias a la vez. La persona a la que se asigna, o cada miembro del equipo, recibe una notificación según indique la fila **Excepción asignada a mí** de sus [Ajustes de notificaciones](/docs/notifications/notification-settings); quien la asignó no la recibe.

**Crear monitor**, en el menú ⋯ de la parte superior de la página de la excepción, abre un nuevo [monitor de excepciones](/docs/monitor/exceptions-monitor) para el tipo de esta excepción en su servicio, para avisarle cuando vuelva a ocurrir. Se ofrece a quienes pueden crear monitores.

**Actividad**, al final de la **Vista general** de la excepción, dice quién la cambió y cuándo, lo más reciente primero: quién la resolvió, reabrió, archivó o asignó, fusionó otra excepción con ella o separó una, y cuándo volvió a ocurrir después de resolverse. Ahí está cada cambio, hecho en la página de la excepción, en la lista, en **Acciones masivas**, mediante la API o por OneUptime mismo, y un cambio hecho con una clave de API lleva el nombre de la clave.

## Clases de error

Cada excepción tiene una clase de error, que dice de quién es el problema. OneUptime AI la fija cuando revisa un insight sobre la excepción, como una excepción nueva o que se dispara: consulte [AI SRE](/docs/ai/ai-sre#hallazgos-detección-proactiva). Una excepción que no ha revisado se queda en `unknown`.

| Clase | Qué significa | En **Problemas** |
| --- | --- | --- |
| `code-fault` | Un defecto en el código. La única clase que la IA corrige por su cuenta. | Sí |
| `infrastructure` | Un tiempo de espera agotado, una conexión cortada o recursos agotados. | Sí |
| `unknown` | Aún sin clasificar. | Sí |
| `user-error` | El resultado de una entrada no válida de un usuario. | No |
| `expected-denial` | Una comprobación que hace su trabajo, como un inicio de sesión rechazado. | No |

Con **Archivar las excepciones esperadas** activado, en los ajustes de los insights de IA, las excepciones que la revisión identifica como denegaciones esperadas se archivan por usted.

## Explicarla con IA

En la parte superior de la **Vista general** de una excepción, **Explicar con OneUptime AI** pregunta a OneUptime AI qué salió mal. Lee la stack trace, la traza y los registros de la última ocurrencia, y los despliegues del servicio en torno al momento en que empezó la excepción, y responde en la tarjeta **Qué pasó**:

| Parte | Qué dice |
| --- | --- |
| **Qué pasó** | Una o dos frases, lo seguro que está OneUptime AI y dónde está el fallo: el código, una dependencia, la infraestructura, una entrada incorrecta o la configuración. |
| **Causa raíz probable** | La causa, y el frame, el span, la línea de registro o el despliegue que la muestra. |
| **Corrección sugerida** | Qué cambiar. |
| **Dónde mirar** | Los frames de la stack trace que conviene abrir primero. |
| **Próximos pasos** | Como mucho tres pasos para confirmarla o corregirla. |

La explicación se guarda en la excepción, así que la siguiente persona que la abre la lee al momento, y **Explicar de nuevo** pide una nueva. **Corregir con IA** abre la página **Corregir con IA** de la excepción, y **Hacer una pregunta de seguimiento** abre Ask AI sobre la excepción.

Los ID, las direcciones de correo e IP y los tokens se quitan de todo lo que se envía, y de los atributos de un span solo se envían unos pocos, como su ruta y su código de estado. La explicación usa el proveedor de LLM y los créditos de IA del proyecto, y no se ofrece mientras **Habilitar IA** esté desactivado. Cualquiera que pueda leer la excepción puede pedir una.

Debajo de las tarjetas, **Excepciones similares** enumera hasta cinco excepciones más que se parecen a esta: el **Mismo mensaje** una vez quitados los valores, la **Misma ubicación en el código** de su código, o un **Mensaje similar** con la mayoría de las mismas palabras. Una misma causa puede acabar en varias excepciones, así que **Comprobar con OneUptime AI** dice de cada una si es **Probablemente el mismo error**, **Un error relacionado** o **Un error distinto**, y por qué. La comprobación usa los créditos de IA del proyecto y no se ofrece mientras **Habilitar IA** está desactivado. Su respuesta se guarda hasta la siguiente ocurrencia.

Fusione con esta excepción una que OneUptime AI llame **Probablemente el mismo error**, del mismo servicio, con **Fusionar** a su lado: sus ocurrencias, las anteriores y cada nueva, cuentan desde entonces en esta excepción y aparecen en su página, y sale de la lista. **Fusionadas con esta excepción**, debajo, enumera lo fusionado, y **Separar** al lado de cada una, o en la página de una excepción fusionada, le devuelve su propio lugar en la lista, con sus ocurrencias desde entonces. Fusionar y separar requieren permiso para editar excepciones. Quién fusionó una excepción, y quién la separó, aparece en su página **Registros de auditoría**; la excepción con la que se fusionó no recibe ninguna entrada, porque no cambió nada que alguien hubiera configurado en ella.

## Corregirla con IA

La página **Corregir con IA** empieza con una sola tarea, que se inicia con **Corregir con IA**. Se ejecuta como una tarea de IA que abre un pull request en su repositorio de código, y lo que hace el pull request depende de la [clase de error](#clases-de-error) de la excepción:

| Clase de error | Qué hace el pull request |
| --- | --- |
| `user-error` o `expected-denial` | Gestiona mejor el error, sin cambiar lo que hace el código: comprueba antes la entrada con un mensaje claro, mantiene los datos de usuario fuera del mensaje y marca el error como gestionado. |
| Cualquier otra, o aún sin clasificar | Encuentra la causa raíz en su código y la corrige. |

Tres pasos debajo explican cómo funciona: la tarea lee el stack trace y encuentra el código que lanzó la excepción, cambia ese código en su repositorio en una rama propia y abre un pull request para que usted lo revise. Nada cambia hasta que lo fusione. Una vez ejecutada, su botón dice **Volver a corregir**, o **Volver a intentar** cuando el intento falló o no encontró ninguna corrección.

En la sección **Otras tareas de IA**, plegada debajo, **Iniciar** abre los demás pull requests:

| Tarea | Qué hace el pull request |
| --- | --- |
| **Corregir el código** | Corrige la causa raíz. Aparece cuando **Corregir con IA** gestiona un error esperado. |
| **Gestionar mejor el error** | Gestiona mejor un error esperado, como arriba. Aparece cuando **Corregir con IA** corrige el código. |
| **Escribir una prueba de regresión** | Añade una prueba que reproduce la excepción y falla hasta que se corrija el error. No corrige el error. |

La IA necesita antes tres cosas: un proveedor de LLM, un repositorio conectado (en GitHub, GitLab, Forgejo o Gitea, o en cualquier servidor Git) y un agente de IA en línea que ejecute la tarea. La página comprueba cada una y enlaza a lo que falte. Las tareas se pausan mientras la excepción está resuelta o archivada. Consulte [Código](/docs/ai/ai-agent). Iniciar una tarea requiere permiso para editar el repositorio en el que trabaja: quien solo puede leer la excepción ve sus tareas, pero no puede iniciar ninguna.

## Encontrar y corregir excepciones nuevas o en aumento con IA

Cada 15 minutos OneUptime revisa sus excepciones en busca de las nuevas, de las que de repente ocurren mucho más a menudo y de los servicios cuyas excepciones no traen stack trace, y registra lo que encuentra como insights de IA, con las pruebas. Después, OneUptime AI analiza cada uno que persiste y abre un pull request para los que puede corregir cuando la corrección está activada. Nunca se fusiona nada: su equipo revisa cada pull request.

| Hallazgo | Cuándo lo registra OneUptime | El pull request |
| --- | --- | --- |
| **Nueva excepción** | Una excepción vista por primera vez en las últimas 48 horas que ocurrió 3 o más veces y sigue ocurriendo. En las primeras 24 horas de un servicio, cuando aún nadie puede saber cuáles de sus errores son nuevos, solo a partir de 50 veces. Una excepción que vuelve después de que OneUptime cerrara su hallazgo recibe uno nuevo. | Corrige la excepción, o la gestiona mejor. |
| **Pico de excepciones** | Una excepción vista por primera vez hace más de 48 horas que ocurrió 10 o más veces en la última hora, a 5 o más veces su ritmo por hora de las 24 horas anteriores. | Corrige la excepción, o la gestiona mejor. |
| **Stack trace faltante** | Las excepciones que un servicio registró en el último día no traen stack trace y, en conjunto, ocurrieron 20 o más veces. | Hace que el servicio registre un stack trace con cada excepción. |

El pull request de una excepción nueva o en aumento es la propia tarea de IA de la excepción, la que inicia su página **Corregir con IA**, y espera a que OneUptime AI analice el hallazgo. Si encuentra el código culpable (`code-fault`), el pull request lo corrige, como hace **Corregir el código**. Si encuentra un error esperado (`user-error` o `expected-denial`), el pull request gestiona mejor el error, como hace **Gestionar mejor el error**. Cualquier otro veredicto no abre ningún pull request por su cuenta. Con **Archivar las excepciones esperadas** activado, una denegación esperada se archiva en su lugar y no recibe ningún pull request.

OneUptime AI abre uno por su cuenta solo para una excepción lanzada en su propio código: una cuyo stack trace tiene un frame de su código, no solo frames de bibliotecas o del entorno de ejecución. Un pull request que alguien cerró sin fusionar pausa los automáticos para esa excepción. Cualquiera puede pedir igualmente cualquiera de ellos con **Corregir con IA** en el hallazgo.

### Activarlo

**Excepciones → IA → Ajustes** contiene dos interruptores: **Encontrar excepciones nuevas o en aumento**, activado de forma predeterminada en todos los proyectos (de solo lectura; no cambia ningún código), y **Corregir excepciones nuevas o en aumento con pull requests**, desactivado hasta que lo actives. Mientras **Encontrar excepciones nuevas o en aumento** está desactivado, las excepciones nuevas o en aumento son de los insights de IA, como antes: consulte [AI SRE](/docs/ai/ai-sre#hallazgos-detección-proactiva). Con **Habilitar IA** desactivado, se siguen encontrando, pero OneUptime AI no hace nada con ellas. Para abrir pull requests, OneUptime AI necesita un repositorio conectado en [Código](/docs/ai/ai-agent): la página indica primero lo que falta. El código de cada repositorio se cambia en el Runner que el repositorio elige en Código.

OneUptime AI abre por su cuenta como máximo 5 pull requests al día (UTC), para toda la telemetría que corrige, uno por hallazgo, y nunca más que el límite de pull requests de IA abiertos de un repositorio.

### Reglas de IA

Sin reglas, la IA de OneUptime analiza cada excepción que encuentra y abre una pull request para cada una que pueda corregir mientras la corrección está activada. Las **Reglas de IA** de **Más ajustes** lo acotan, en tres pasos:

| Paso | Qué decide |
| --- | --- |
| **Coincidencia** | Qué servicios: los elegidos, los que tienen ciertas etiquetas o aquellos cuyo nombre coincide con un patrón. |
| **Investigar** | **De inmediato**, o **Solo si sigue encontrándose tras una espera**: una excepción que desaparece durante la espera no se analiza. |
| **Corrección** | **No corregir**, **Preguntar antes de corregir** o **Corregir sin preguntar**. Preguntar primero deja el pull request en manos de una persona: el hallazgo ofrece **Corregir con IA**. |

En **Más campos** una regla elige los repositorios de código, los servidores MCP y el proveedor de LLM que OneUptime AI puede usar para ella. Si no se elige ninguno, puede usar cualquiera, y el proveedor de LLM predeterminado del proyecto. Su **Contexto de IA** contiene [notas sobre lo que coincide con ella](/docs/ai/ai-context#las-notas-propias-de-una-regla-de-ia), que OneUptime AI lee después de las del proyecto.

### Ver lo que hizo

- **Excepciones → IA → Hallazgos** muestra lo que OneUptime encontró, cada hallazgo con sus pruebas, incluidos los frames de su código en su stack trace. **Ver grupo de excepciones** abre la excepción, y en los stack traces faltantes de un servicio, **Abrir en Excepciones** abre sus excepciones no resueltas del último día.
- **Excepciones → IA → Actividad** muestra cada investigación y cada pull request, lo más reciente primero, con el estado de cada uno y lo que encontró cada investigación. Un pull request dice cómo está ahora su tarea en Code: una corrección que se volvió a pedir con Volver a intentar después de fallar ya no aparece como fallida y nombra el pull request que abrió.
- El pull request explica por qué se abrió, con un enlace a su hallazgo. El de una excepción nueva o en aumento también enlaza la excepción y aparece en su página **Corregir con IA**. En Código, su tarea nombra la excepción que corrige, o el hallazgo del que vino.

## Análisis de excepciones

La pestaña **Análisis** cuenta sus excepciones **Sin resolver**, **Resuelto** y **Archivado** y su tasa de resolución, y enumera las excepciones más frecuentes, los servicios a los que afectan y las vistas más recientemente.

**Novedades**, en la parte superior de la pestaña, pide a OneUptime AI, con **Resumir con OneUptime AI**, que resuma las excepciones vistas por primera vez en las últimas 24 horas y las que volvieron después de resolverse: unas frases sobre todas, luego cada una en una línea, la más urgente primero, con un enlace a la excepción. Se escribe cuando lo pide y se guarda hasta la siguiente ocurrencia, así que pedirlo otra vez no cuesta nada; usa los créditos de IA del proyecto y no se ofrece mientras **Habilitar IA** está desactivado.

## Solución de problemas

:::details Una excepción que acabo de lanzar no está en la lista
Compruebe primero la vista: **Problemas** oculta los errores de usuario y las denegaciones esperadas, así que elija **Todos**. Después amplíe el intervalo de tiempo y compruebe que la excepción se registró en un span, o en un registro con un stack trace.
:::

:::details Un error aparece como varias excepciones
La huella incluye el mensaje y el stack trace. Cuando difieren, por ejemplo cuando un mensaje incluye un número corto o un nombre que cambia en cada llamada, cada variante es su propia excepción. Las excepciones nuevas se agrupan en cambio por las funciones de su propio código, o por un mensaje sin sus números de tarjeta, de la Seguridad Social y de teléfono, así que esto afecta sobre todo a excepciones registradas antes; fusione dos que sean el mismo error desde **Excepciones similares**. Una regla de depuración no divide una excepción: se agrupa por lo que decía antes de aplicarse las reglas. Una excepción encontrada en registros que una regla dividió en dos en una versión anterior de OneUptime sigue dividida. En cuanto llega una nueva ocurrencia, ambas aparecen marcadas como **Separada** en la lista de excepciones, y la página de cada una nombra a la otra: **Fusionar excepciones** allí las vuelve a unir en una sola, sin OneUptime AI. Se conserva la más antigua de las dos, y **Separar** lo deshace.

Para listar solo esos pares, active **Separadas por una regla de depuración** junto a **Asignadas a mí**: cada par aparece entonces una sola vez, por la excepción que la regla separó, y el gráfico y los recuentos de la barra lateral solo cuentan esas excepciones. El botón aparece mientras el proyecto tenga un par por fusionar, con cuántos de ellos hay en la lista con su estado, su intervalo de tiempo y sus filtros, y las vistas guardadas y los enlaces lo conservan.

Cuando OneUptime no puede leer a qué excepción pertenece una ocurrencia, lo vuelve a intentar y cuenta la ocurrencia en cuanto puede: nunca crea una segunda excepción para un error que ya tiene. Una excepción que una versión anterior de OneUptime creó dos veces de ese modo, la segunda alertando como una excepción nueva, se vuelve a fusionar con la primera en su siguiente ocurrencia, o tras una actualización si su error no vuelve a ocurrir: se conserva la más antigua, nada genera una alerta, y **Separar** lo deshace. Un par del que OneUptime no puede demostrar que sea un solo error, como uno cuyo texto cambió una regla de depuración, sigue siendo dos: fusiónelas desde **Excepciones similares**.
:::

:::details La huella de una excepción cambió
Cuando una regla de depuración oculta parte de aquello con lo que se calculó la huella de una excepción, como un número de tarjeta en su mensaje, cualquiera que lea la excepción podría calcular el hash de suposiciones sobre el valor oculto y compararlas con la huella. Por eso, en su siguiente ocurrencia que la regla modifique, OneUptime pasa la excepción a una huella calculada con una clave de su proyecto. Sigue siendo la misma excepción, con su estado, su asignación, su historial y sus recuentos. Las ocurrencias registradas antes conservan la huella anterior hasta que termina su retención, y la página de la excepción las sigue mostrando; después, la huella anterior se elimina. Un valor que OneUptime quita antes de calcular la huella, como una dirección de correo electrónico, no cambia nada. Una excepción de un programa Java que una versión anterior de OneUptime agrupó por una clase que la JVM crea mientras se ejecuta, como `$Proxy45`, se mueve de la misma manera en su siguiente ocurrencia: esos nombres cambian con cada reinicio, así que ya no cuentan.
:::

:::details Una excepción resuelta vuelve una y otra vez
Una ocurrencia nueva reabre una excepción resuelta a propósito: el error sigue ocurriendo. Compruebe que la corrección llegó a la versión que la informa, o archive la excepción si ya no quiere saber de ella. Si los pods antiguos de la versión siguen informándola durante un despliegue, use **Resolver en la próxima versión** en su lugar.
:::

## Próximos pasos

:::cards
- [Monitor de excepciones](/docs/monitor/exceptions-monitor): Recibir alertas cuando las excepciones se disparen.
- [Source maps](/docs/telemetry/source-maps): Stack traces legibles para código de navegador.
- [Código](/docs/ai/ai-agent): Cómo la IA corrige código y abre pull requests.
- [Explorador de trazas](/docs/telemetry/traces-explorer): Ver la solicitud en la que ocurrió una excepción.
:::
