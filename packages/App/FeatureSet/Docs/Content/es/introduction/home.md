# Página de inicio y atajos

Inicio es la primera página que ves en un proyecto. Te dice de un vistazo si algo te necesita ahora mismo, y guía a un proyecto nuevo por su primera configuración. Esta página explica qué muestra Inicio, cómo encontrar cualquier producto, página o acción en el panel, y los atajos de teclado que te ahorran viajes por los menús.

:::cards
- [Qué muestra Inicio](#qué-muestra-inicio): Si algo va mal, qué te necesita, qué contiene el proyecto y todos los productos.
- [Orientarse](#orientarse): El menú Productos y las barras de la parte superior de cada página.
- [Buscar](#buscar-una-página-un-ajuste-o-una-acción): Encontrar cualquier página, ajuste o acción escribiendo su nombre.
- [Atajos de teclado](#atajos-de-teclado): Ir a Inicio, a Monitores o a Incidentes con dos teclas.
:::

## Qué muestra Inicio

Abre **Inicio** en la barra superior, o pulsa `g` y luego `h` desde cualquier sitio. Inicio es la vista general de tu proyecto, una sola página sin menú lateral. De arriba abajo, muestra:

1. Un cuadro de búsqueda, con **Declarar incidente** y **Crear** al lado.
2. Una franja que dice si algo va mal, con cinco números que cuentan lo que necesita atención.
3. **Te damos la bienvenida a OneUptime 👋**, una lista para un proyecto nuevo, hasta que esté completa, y luego **Más por configurar** mientras quede algo.
4. **Requiere atención**, cada problema abierto ahora mismo, por su nombre.
5. **Tu proyecto**, de qué se compone el proyecto, y **Próximos mantenimientos** cuando hay alguno programado.
6. **Explora OneUptime**, todos los productos, una categoría cada vez.

Mientras se muestra la lista **Te damos la bienvenida a OneUptime 👋** de un proyecto nuevo, ocupa todo Inicio: lo primero que ves es qué hacer primero. Un incidente abierto, o cualquier otra cosa que necesite a alguien, sigue apareciendo encima. Oculta la lista, o termínala, y vuelve el resto de Inicio.

### Buscar y crear

El cuadro de búsqueda abre la búsqueda, igual que `Mod` + `K`: escribe el nombre de cualquier página, monitor, incidente, alerta, página de estado o política de guardia. Consulta la sección [Buscar](#buscar-una-página-un-ajuste-o-una-acción). **Declarar incidente** abre el formulario para declarar un incidente. **Crear** ofrece **Crear monitor**, **Programar mantenimiento** y **Crear anuncio**. Cada uno solo se muestra a quien tiene permiso para usarlo.

### El titular

La franja superior dice con palabras cómo está todo. Lo más urgente que hay abierto decide, y le da a la franja su color:

| Cuándo | Inicio dice |
| --- | --- |
| Hay un incidente abierto | **Tus usuarios se ven afectados**, en rojo |
| No hay ningún incidente abierto, pero hay alertas abiertas, monitores no operativos o SLO en riesgo | **Algo requiere atención**, en ámbar |
| No hay ningún problema y hay un mantenimiento en curso | **Hay un mantenimiento en curso** |
| Hay monitores funcionando y no hay nada abierto | **Todos los sistemas están operativos** |
| El proyecto aún no tiene monitores | **Aún no se monitoriza nada** |

Al lado, Inicio indica cuándo cargó el proyecto por última vez, y **Actualizar** lo vuelve a cargar. Inicio también sigue lo que cuenta a medida que cambia: cuando se crea, cambia o elimina un incidente, una alerta, un monitor, un evento de mantenimiento o un SLO, la línea, los números, **Requiere atención** y **Próximos mantenimientos** se ponen al día sin recargar: en segundos tras un cambio y, mientras sigan llegando cambios, con medio minuto de retraso como mucho. Cuántos monitores y SLO tiene el proyecto se pone al día en cinco minutos como mucho, y al instante con el primero. Cuando vuelves a una pestaña de Inicio después de un minuto o más, se actualiza sola.

Mientras todavía no se monitoriza nada, la línea termina con el botón **Crea tu primer monitor**, que abre la configuración guiada **Saber cuándo cae mi sitio web o mi API**, salvo que la lista de debajo ya ofrezca ese paso. Solo lo ven las personas que pueden crear monitores.

### Los cinco números

Junto al titular, cada número cuenta algo y abre la lista que hay detrás, en el producto al que pertenece. Un número mayor que cero va en color, y un cero, en gris.

| Número | Qué cuenta | Abre |
| --- | --- | --- |
| **Incidentes activos** | Incidentes que no están resueltos | **Incidentes → Incidentes activos** |
| **Alertas activas** | Alertas que no están resueltas | **Alertas → Alertas activas** |
| **Monitores no operativos** | Monitores cuyo estado no es uno operativo. Los monitores archivados, y los que tienen el monitoreo desactivado, no cuentan. | **Monitores → No operativo** |
| **Mantenimiento en curso** | Eventos de mantenimiento en curso | **Mantenimiento programado → Eventos de mantenimiento en curso** |
| **SLO en riesgo** | SLO activados que están en riesgo o han agotado su presupuesto de error | **SLO** |

Mientras algún SLO esté en riesgo, **SLO en riesgo** abre la lista **SLO** filtrada a esos SLO. Un proyecto sin monitores ve **Aún no hay monitores**, y uno sin SLO ve **Aún no hay SLO**: un proyecto vacío no es lo mismo que uno sano. Esos dos abren entonces las listas **Monitores** y **SLO**, donde creas uno.

### Filtrar Inicio por propietario

Cuando varios equipos comparten un proyecto, el chip **Propietario** que hay sobre el titular limita Inicio al trabajo de las personas y los equipos que elijas. Es el mismo chip que en las listas de incidentes, alertas, monitores, mantenimientos programados y SLO, y funciona igual: lo que posee cualquiera de ellos, lo que no posee ninguno de ellos, lo que no tiene propietario o lo que tiene alguno. La propiedad es directa: los elementos de un equipo son aquellos de los que el equipo es propietario, no aquellos de los que solo lo son sus miembros. **Yo** y **Mis equipos** van primero en él, como en cada lista: elige **Mis equipos** para ver lo que es de los equipos de los que eres miembro. Un enlace los conserva tal cual, así que quien lo abre ve lo suyo.

Mientras Inicio está filtrado, el titular, los cinco números, **Requiere atención** y **Próximos mantenimientos** cuentan solo lo que coincide, y la línea bajo el titular lo indica. Siguen actualizándose cuando algo cambia, también cuando alguien añade un propietario a un incidente o a una alerta, o quita uno. Cada número y **Ver todo** abren su lista con el mismo chip **Propietario**, así que la lista muestra lo que Inicio contó. Cuando nada abierto coincide, el titular dice **Nada abierto coincide con el filtro de propietario**. **Tu proyecto** y **Explora OneUptime** siguen mostrando todo el proyecto, igual que la cantidad de monitores y SLO que distingue un proyecto vacío de uno sano. Los casos de seguridad, las ejecuciones de playbook, los problemas de datos, las excepciones y los hallazgos de IA no tienen propietarios, así que **Requiere atención** los deja fuera mientras Inicio está filtrado, y también **Configuración**. El filtro nunca te muestra más de lo que podías ver antes: un incidente privado sigue viéndolo solo quien tiene permiso para verlo.

El filtro se guarda en la dirección de la página: guarda en marcadores o comparte un Inicio filtrado, o abre una lista desde él y vuelve atrás, e Inicio sigue filtrado. Inicio también lo recuerda por ti: sigue puesto la próxima vez que lo abras. **Borrar todo** vuelve a mostrar todo el proyecto. El chip se ofrece a quienes pueden ver de quién son los incidentes, las alertas, los monitores, los mantenimientos programados y los SLO. Para los demás, Inicio no tiene el chip, y un enlace a un Inicio filtrado muestra todo el proyecto.

### La lista de bienvenida

La primera vez que un Propietario del proyecto o un Administrador del proyecto abre Inicio en un proyecto nuevo, la tarjeta lo saluda por su nombre y pregunta **¿Qué quieres hacer primero?** Elige uno o más objetivos, como **Saber cuándo cae mi sitio web o mi API**, y haz clic en **Continuar**: la lista contendrá los pasos que necesitan esos objetivos. Mientras eliges, indica cuántos pasos son y cuánto tardan aproximadamente. **Solo estoy mirando** te lleva directamente al resto de Inicio y deja una línea para volver a mostrar la lista. Para responder de nuevo más tarde, haz clic en **Cambiar** en la lista. A un proyecto que ya usa monitores, telemetría o guardias no se le pregunta.

Cada paso se marca solo cuando la cosa funciona, no cuando existe un registro, y todas las personas que configuran el proyecto ven la misma lista, en cada dispositivo:

| Paso | Completado cuando | Abre |
| --- | --- | --- |
| **Importa desde tu herramienta actual** | Termina una importación desde otra herramienta. | **Importar desde otra herramienta** |
| **Crea tu primer monitor** | Llega su primera comprobación. | La configuración guiada **Saber cuándo cae mi sitio web o mi API**, o la lista **Monitores** para quien no puede crear monitores. |
| **Conecta un servidor o un clúster** | Llegan sus primeras métricas. | La configuración guiada **Conecta tus servidores, Kubernetes o nube** |
| **Envía tus primeros logs, métricas o trazas** | Llegan los primeros logs, métricas, trazas, excepciones o perfiles del proyecto. | La configuración guiada **Envía registros, métricas y trazas, y recibe alertas** |
| **Configura una política de guardia** | Se confirma un aviso de prueba, un aviso llega a alguien, o una regla de guardia o un monitor ejecuta una política que puede llegar a alguien. | La configuración guiada **Avisar a la persona adecuada cuando algo falle** |
| **Publica una página de estado** | Una página de estado muestra un monitor. | La configuración guiada **Publica una página de estado**, o la lista **Páginas de estado** para quien no puede crear páginas de estado. |
| **Invita a tu equipo** | Alguien acepta tu invitación. | **Usuarios** |

El paso que toca primero está marcado con **Siguiente paso**. En el plan Free de OneUptime Cloud, que incluye una persona, **Invita a tu equipo** indica que necesita el plan Growth y abre **Facturación**. En un servidor autoalojado que aún no está configurado, sus administradores ven en su lugar la tarjeta del propio servidor encima de la lista, con **Terminar la configuración**, que abre el panel de administración.

Cada paso indica cuánto tarda aproximadamente, la lista indica cuánto tiempo queda, y el siguiente paso tiene su propio botón **Iniciar**.

Un paso cuyo registro existe pero todavía no funciona dice por qué debajo, con las palabras de **Salud de la configuración**: una página de estado que no muestra ningún monitor, un monitor que nada comprueba, una política de guardia que nada ejecuta o que no llega a nadie, una invitación que nadie ha aceptado. El paso abre entonces la página que lo corrige y, cuando es el siguiente, su botón nombra la corrección, como **Añadir monitores**.

Una vez marcado **Configura una política de guardia**, y mientras solo el correo pueda avisarte, **Recibir avisos por SMS o llamada telefónica** sigue debajo: abre la configuración guiada **Avisar a la persona adecuada cuando algo falle**, para añadir tu teléfono o la app móvil. Solo lo ven las personas que pueden crear políticas de guardia.

Una configuración guiada hace todo el trabajo en una sola página, paso a paso, y termina con lo que configuró y qué hacer después. Para volver a abrirla más tarde, busca su nombre.

Junto a sus pasos, una configuración guiada enumera lo que configura, marcado a medida que avanzas, e indica cuánto tarda aproximadamente.

Bajo los pasos, una línea abre **Cómo funciona OneUptime**: todo lo que hace OneUptime y cómo encaja todo.

```mermaid title="Cuándo aparece la lista de bienvenida"
flowchart TB
    open["Se abre Inicio"] --> answered{"¿Objetivos elegidos<br/>u omitidos?"}
    answered -->|"No"| question["¿Qué quieres<br/>hacer primero?"]
    answered -->|"Sí"| hidden{"¿La ocultaste<br/>tú?"}
    hidden -->|"Sí"| line["Una línea para<br/>volver a mostrarla"]
    hidden -->|"No"| done{"¿Todos los pasos<br/>hechos?"}
    done -->|"Sí"| gone["Más por configurar,<br/>mientras quede algo"]
    done -->|"No"| shown["La lista, con<br/>los pasos pendientes"]
```

La lista desaparece para todos cuando todos los pasos están hechos. Para ocultarla antes, haz clic en **Ocultar**: se oculta solo para ti, en cada dispositivo, y queda una línea con **Mostrarlo** y **Cómo funciona OneUptime**. Las personas invitadas al proyecto como miembros no ven la lista. **Cómo funciona OneUptime** sigue a un clic, en cualquier proyecto: ábrelo desde **Ayuda** o con el botón junto a **Explora OneUptime**.

Cuando la lista está completa, **Más por configurar** ocupa su lugar bajo el titular, como una tarjeta más: los pasos esenciales que tus objetivos no trajeron, como una página de estado y tu equipo, cada uno hasta que funcione, con **Recibir avisos por SMS o llamada telefónica** primero mientras solo el correo pueda avisarte. Su **Ocultar** la oculta para ti, sin dejar ninguna línea.

**Cómo funciona OneUptime** se abre en **Cómo encaja todo**: los cuatro pasos por los que pasa un problema, **Detectar**, **Responder**, **Comunicar** y **Mejorar**, cada uno con los productos que lo hacen. Después vienen las categorías del menú **Productos**, cada una con sus productos y para qué sirve cada uno: elige una, o pasa a la siguiente con las flechas del teclado o **Siguiente**. Haz clic en un producto para abrirlo. Los productos que tu proyecto oculta no aparecen.

### Requiere atención

**Requiere atención** lista, por su nombre, lo que cuentan los números: los incidentes abiertos, las alertas abiertas, los monitores no operativos, los SLO en riesgo y los mantenimientos en curso, primero lo más urgente. Para los productos que usa tu proyecto, también lista los casos de seguridad abiertos, las ejecuciones de playbook que esperan aprobación, los problemas abiertos de seguridad y de observabilidad de datos, las excepciones sin resolver y los nuevos hallazgos de IA. Cada fila muestra su gravedad o su estado, dice cuándo empezó un incidente o una alerta y cuándo termina un mantenimiento, y abre el elemento. De cada tipo se muestran hasta cinco, con **Ver todo** para el resto, que abre la misma lista que su número. Cuando no hay nada abierto, dice **Nada requiere tu atención**.

Entre los incidentes y las alertas, lo que nadie ha reconocido todavía va primero, en negrita, como un correo sin leer. En cuanto alguien se encarga, su fila se vuelve discreta. Las filas de incidentes, alertas, monitores, SLO y mantenimientos dicen también de quién son, o **Sin propietario**. **A tu cargo** marca lo que te toca mirar: es tuyo o de uno de tus equipos, tienes un rol en ello o estás de guardia para una política de guardia a la que avisa.

### Salud de la configuración

Cuando algo en la configuración del proyecto impediría avisar a las personas, **Requiere atención** termina con **Configuración**: cuántas cosas conviene revisar. Abre **Salud de la configuración**, que empieza con una línea del color del hallazgo más grave: cuántos problemas impedirían avisar a las personas, cuántas cosas conviene corregir, o **Nada que corregir**. Debajo, la página lista lo que está mal configurado, lo más grave primero, bajo **Los avisos no llegarán**, **Conviene corregir** y **Sugerencias**: un monitor que no avisa a nadie, una política de guardia que nada ejecuta, una persona a la que no se puede avisar, los SMS desactivados, una programación de guardia sin nadie de guardia, una página de estado que no muestra ningún monitor, un dominio personalizado cuyo certificado SSL no se ha podido emitir, una clave de ingesta con la que no ha llegado ningún dato. Cada hallazgo dice en una frase qué está mal, con los nombres de tus monitores, políticas y personas en negrita, los monitores o políticas a los que afecta tras **Afecta a**, y justo debajo el botón que abre su corrección. Dos se corrigen ahí mismo, después de que un diálogo diga exactamente qué cambiará: **Activar SMS** (o las llamadas telefónicas, WhatsApp o Telegram), para quien pueda activarlo, y **Crear regla de guardia**, que activa la política de guardia que elijas para un monitor que no avisaba a nadie. Los hallazgos de un monitor son los cortes que nombra su tarjeta **Cuando falla**, y una política de guardia que nada ejecuta, o un dominio personalizado que no abre su página de estado, también lo dice arriba de la página de la política o de la página de estado. Cada propietario al que, según la tarjeta, nunca llega el correo de creación también es un hallazgo que conviene corregir, con la misma página para arreglarlo. La configuración de Twilio o el servidor de correo propios de un proyecto cuyos mensajes fallan es un hallazgo de que los avisos no llegarán, con desde cuándo falla y, para los Propietarios del proyecto y los Administradores del proyecto, lo que respondió Twilio o el servidor de correo en **Detalles**: **Abrir configuración de Twilio** o **Abrir configuraciones de SMTP personalizado** abre su tabla. Una conexión de Slack o de Microsoft Teams que rechaza las publicaciones de OneUptime, como una app desinstalada de Slack, es un hallazgo de que los avisos no llegarán, y una regla de notificación cuyo canal rechaza sus publicaciones, como un canal archivado, conviene corregirla: cada uno dice desde cuándo y, para quien pueda leer la conexión o la regla, lo que respondió Slack o Microsoft Teams en **Detalles**. **Volver a conectar** abre la página del espacio de trabajo, y **Abrir reglas de notificación**, las reglas de notificación del proyecto. Un host, clúster Kubernetes o host Docker que envía datos a OneUptime sin que ningún monitor alerte sobre él es una sugerencia aparte: **Añadir monitores** abre sus **Recomendaciones**, donde sus monitores recomendados se crean para él, o para todos los de su tipo a la vez. Un hallazgo que tu equipo deja así a propósito se puede descartar con un motivo, para todos, y restaurar desde **Descartado**. La búsqueda encuentra la página como **Salud de la configuración**, y Preguntar a la IA responde a "¿está bien mi configuración?" a partir de ella.

### Tu proyecto

**Tu proyecto** cuenta los **Monitores**, las **Páginas de estado**, las **Políticas de guardia**, los **SLO**, los **Servicios**, los **Paneles** y los **Flujos de trabajo** del proyecto, sin contar los archivados. Cada fila abre su lista. Un tipo del que el proyecto no tiene ninguno muestra **Configurar** en lugar de un número.

**Próximos mantenimientos** lista las tres próximas ventanas de mantenimiento programado, la más cercana primero. No aparece cuando no hay nada programado.

### Explora OneUptime

**Explora OneUptime** muestra los productos del menú **Productos** una categoría cada vez, empezando por los esenciales. Cada producto dice para qué sirve y se abre al hacer clic en él. Los productos que tu proyecto oculta están en su última pestaña, **Más productos**, con una nota que dice que siguen funcionando.

## Orientarse

Todo en OneUptime está bajo **Productos** en la barra superior. El menú presenta sus grupos como las filas de una sola lista, y siempre se abre con el primero de ellos, los esenciales, desplegado: Monitores, Incidentes, Alertas, Guardia, Páginas de estado, Mantenimiento programado y SLO. Cada uno de los demás grupos (Observabilidad, Seguridad, IA y código, Recursos, Infraestructura, Nube, Paneles y automatización y Ajustes) está plegado en una fila de la misma lista. Cada fila nombra los productos del grupo y dice cuántos son. Haz clic en una fila para desplegarla o plegarla, o llega a ella con las flechas y pulsa **Intro**.

- **La búsqueda lo encuentra todo.** Escribe en el cuadro de búsqueda del menú para encontrar cualquier producto por su nombre, por lo que hace o por una palabra conocida como `k8s` o `RUM`. La búsqueda mira también dentro de los grupos plegados.
- **Empiezas donde estás.** El grupo de la página en la que estás se despliega solo, y los productos que abriste hace poco aparecen arriba.
- **Tus elecciones se mantienen.** El menú recuerda, en tu navegador, qué otros grupos desplegaste o plegaste. Los esenciales vuelven a estar desplegados cada vez que abres el menú, aunque los hayas plegado.
- **En un teléfono**, el botón del menú lista los productos de la misma manera: los esenciales desplegados arriba, y cada uno de los demás grupos como una fila que se abre con un toque.
- **Productos que el proyecto no usa.** Un Propietario del proyecto o un Administrador del proyecto puede ocultarlos en **Ajustes del proyecto → Básico → Productos**. Un producto oculto pasa a **Más productos**, la última fila del menú: la búsqueda lo sigue encontrando, sus páginas siguen funcionando y sus datos siguen llegando. Cuando uno empieza a recibir datos, Inicio se lo dice a quienes pueden volver a mostrarlo.
- **Fijar.** Mantén un producto en la barra superior, junto a **Inicio** y **Productos**: pulsa la chincheta de su tarjeta en el menú, o **Fijar** junto al título de su página. Puedes fijar cinco, y te acompañan en cada navegador. En un teléfono, tus productos fijados aparecen primero en el menú.
- **Lo que se usa.** En cada grupo salvo los esenciales y Ajustes, los productos que usa tu proyecto aparecen primero, y uno que aún no has configurado dice **Sin configurar**. En OneUptime Cloud, un producto que tu plan no incluye nombra el plan que lo incluye.

### Las barras superiores

Dos barras recorren la parte superior de cada página.

| Dónde | Qué hay |
| --- | --- |
| Arriba a la izquierda | El selector de proyectos: cambiar a otro de tus proyectos, o crear uno nuevo. |
| Arriba a la derecha | **Buscar** y **Preguntar a la IA**, **De guardia** mientras estás de guardia, la campana de notificaciones con [lo que te espera](#qué-cuenta-la-campana), **Ayuda**, y tu foto, que abre el menú de tu [cuenta](/docs/introduction/your-account). |
| Debajo | **Inicio** y **Productos** a la izquierda, **Ajustes de usuario** a la derecha: cómo te localiza OneUptime en este proyecto. |

**Ayuda** empieza por lo que te ayuda a aprender: **Inicio rápido**, **Cómo funciona OneUptime**, **Glosario** y esta documentación (**Documentación**). Debajo están la lista **Atajos de teclado** y el soporte por correo y en Slack. En una tableta o en una ventana estrecha, **Preguntar a la IA** se quita para ganar espacio: está entre las acciones de **Buscar**. En un teléfono, **Buscar** y **Ayuda** pasan arriba del todo en la lista del botón de menú, **Ayuda** justo debajo de **Buscar**; la campana y tu foto se quedan.

Una palabra con una línea de puntos debajo, como **Sondas** en el formulario de un monitor nuevo, dice qué significa cuando la señalas, llegas a ella con Tab o la tocas. Su **Leer más** abre la palabra en el [Glosario](/docs/introduction/glossary).

### Qué cuenta la campana

La campana cuenta los incidentes, las alertas y los episodios que nadie ha reconocido todavía, en todos los proyectos a los que perteneces, y separa los tuyos de los de los demás.

| En la campana | Qué significa |
| --- | --- |
| Un número rojo | Son los que te esperan: tú o uno de tus equipos es propietario de ellos o del episodio en el que están, tienes un [rol de incidente](/docs/incidents/settings#roles-de-incidente) en ellos, o estás de turno en una política de guardia a la que avisan. Uno que no es de nadie y que no avisa a nadie espera a todos, así que también está en tu número. |
| Un punto | Nada te espera, pero otros tienen algo por reconocer, o queda algo abierto en un producto que usas. |
| Nada | No queda nada por reconocer. |

Pulsa la campana para ver qué hay detrás del número: **Esperándote** y, debajo, **Esperando a otros**. Cada línea abre la lista de exactamente lo que contó, en todos tus proyectos: **Incidentes activos**, **Alertas activas** o la lista de sus episodios. Allí, **Todos**, **No reconocido**, **Esperándote** y **Esperando a otros** están a un clic. Lo que alguien reconoce sale de la campana en segundos, y sigue en su lista hasta que se resuelve.

La campana también tiene tus invitaciones pendientes y, bajo **En este proyecto**, lo que queda abierto en los productos que usas, como las excepciones sin resolver. Nada de eso está en el número rojo.

### Páginas y listas

Sobre el título de cada página, una ruta como *Proyecto › Docker › Ajustes › Reglas del propietario* dice dónde está la página. Cada paso antes del último abre su página.

- **Las listas se mantienen al día solas.** Cuando se crea, cambia o elimina un incidente, una alerta, un monitor o un evento de mantenimiento en cualquier lugar, las listas de incidentes, alertas, episodios, monitores y eventos de mantenimiento lo muestran en segundos, sin recargar, y lo mismo hacen los recuentos que tienen al lado en los menús laterales. Los recuentos de la campana, y las listas **Incidentes activos**, **Alertas activas**, **Episodios de incidente activos** y **Episodios de alerta activos**, siguen todos los proyectos a los que perteneces, no solo el que está abierto. Mientras estás a mitad de algo en una lista, como filas marcadas o un diálogo abierto, la lista espera y se pone al día cuando terminas.
- **En un teléfono, los chips de filtro se pliegan** tras **Filtro**, para que la lista empiece más arriba. Los chips que fijaste siguen a la vista, con **Borrar todo**. Pulsa **Filtro** para ver todos los chips, y otra vez para plegarlos.
- **Las listas recuerdan tus filtros.** Inicio y las listas de incidentes, alertas, sus episodios, monitores, políticas de guardia, programaciones de guardia y políticas de llamadas entrantes se abren con los últimos filtros que pusiste en ellas, propios de cada proyecto. Los chips muestran lo que está puesto, y **Borrar todo** lo borra también para la próxima vez. Un enlace que pone sus propios filtros muestra esos y deja los tuyos como estaban. Se guardan en este navegador hasta que cierras sesión. Una búsqueda no se recuerda.
- **Yo** y **Mis equipos** van primero en el filtro **Propietario** de cada lista con propietarios, como incidentes, alertas, monitores y políticas de guardia: **Yo** encuentra lo que es tuyo, y **Mis equipos** lo que es de los equipos de los que eres miembro. Un enlace o una vista guardada los conserva tal cual, así que quien lo abre ve lo suyo, y **Mis equipos** te sigue cuando entras en equipos y sales de ellos. Mientras no estés en ningún equipo, **Mis equipos** no se ofrece.
- La opción **Columnas** del menú **⋯** de una lista elige qué columnas muestra la lista y en qué orden, y las guarda para ti en este navegador. Un Propietario del proyecto o un Administrador del proyecto también puede marcar ahí **Mostrar estas columnas a todos en este proyecto**: quien no haya elegido sus propias columnas para esa lista las ve, y **Restablecer los valores predeterminados del proyecto** devuelve las tuyas a ellas.
- La opción **Filas compactas**, en el mismo menú, dibuja más bajas las filas de todas las listas, así que una lista larga muestra alrededor de una quinta parte más. La elección se guarda en este navegador.
- **Creado por** y **Creado** dicen quién creó cada registro de una lista, y cuándo. Son dos columnas más en **Columnas**, desactivadas hasta que las actives, en toda lista de cosas que crean las personas, como monitores, páginas de estado y flujos de trabajo. **Creado por** nombra a la persona, la clave de API o el flujo de trabajo, o a **OneUptime** en lo que añadió por su cuenta. Una lista con el botón **Filtro** filtra también por **Creado por**, incluso por alguien que ha dejado el proyecto.
- **En un teléfono, o en una tarjeta demasiado estrecha para sus filas, una lista se muestra como tarjetas, una por fila.** La banda sobre ellas dice en qué orden están, como **Ordenado por Nombre**: púlsala para elegir la columna por la que se ordenan, y **Ascendente** o **Descendente**.
- **Las páginas de un incidente empiezan por su número.** Su encabezado, su paso en la ruta y la pestaña del navegador dicen `INC-42 Checkout is down`, y también los diálogos que lo nombran, así que los incidentes con el mismo título se distinguen. Las alertas, los eventos de mantenimiento y los episodios hacen lo mismo.

## Buscar una página, un ajuste o una acción

Pulsa **Cmd+K** (Mac) o **Ctrl+K** (Windows y Linux), o haz clic en el icono de búsqueda de la barra superior, y empieza a escribir. La búsqueda encuentra:

- **Cada página de los menús**, por el nombre que le da el menú: Claves de API, Eliminar proyecto, Programaciones de guardia, Gravedad del incidente, tus propios Métodos de notificación. Cada resultado dice dónde está, por ejemplo *Ajustes del proyecto › Avanzado*, de modo que las páginas con el mismo nombre (Campos personalizados en Incidentes, Alertas y Monitores) se distinguen fácilmente.
- **Los ajustes de una página**, por el nombre que muestra su tarjeta o su interruptor: *Requerir SSO para iniciar sesión* encuentra SSO, y *Configuraciones de SMTP personalizado* encuentra Canales de notificación. Escribe el nombre en inglés o en tu idioma.
- **Acciones**, por lo que quieres hacer: Declarar incidente, Crear monitor o Eliminar proyecto, que abre la Zona de peligro. Crear página de estado, Crear política de guardia, Crear programación de guardia, Crear panel, Crear flujo de trabajo e Invitar usuario abren el formulario en su lista. Una acción que cambia algo solo se ofrece a quien tiene permiso para hacerla.
- **Tus monitores, incidentes, alertas, páginas de estado y políticas de guardia**, por su nombre, y los incidentes y las alertas también por su número, como `INC-42`. Cada resultado de un incidente o una alerta empieza por su número, así que dos con el mismo título se distinguen.
- **Las personas de tu proyecto**, por nombre o correo electrónico, bajo Usuarios: cada una abre la página de esa persona. Encuentras a las personas que te muestra la página Usuarios.
- **Las páginas propias de un registro**: en una página de estado, *sso* abre su página Inicio de sesión único. En cualquier otro lugar, añade el nombre del registro o su tipo: *status page sso*, o *acme subscribers* para los suscriptores de una página de estado llamada Acme. Solo se ofrecen los registros que puedes ver, y una página que cambió de nombre se sigue encontrando por el antiguo, como *advanced settings*.
- **La documentación**, en un grupo *Documentación* debajo de todo lo demás: las páginas y secciones cuyas palabras coinciden con lo que escribes, en tu idioma, aunque haya una errata. Cada una se abre en una pestaña nueva, para que no pierdas tu sitio.

La búsqueda lee lo que escribes como lo quieres decir:

- Las mayúsculas, los acentos, los espacios y los guiones no importan: *on-call*, *on call* y *oncall* encuentran las mismas páginas, y las palabras pueden ir en cualquier orden.
- Conoce otras palabras para muchas páginas, en inglés: *pager* o *escalation* para Políticas de guardia, *rota* para Programaciones de guardia, *2fa* para la autenticación de dos factores, *remove project* para Eliminar proyecto.
- Añade el nombre del producto para acotar una búsqueda: *incident custom fields* encuentra la página Campos personalizados de Incidentes.
- Una pequeña errata, como *incidnet*, sigue encontrando lo que querías cuando nada coincide tal cual.

Con el cuadro de búsqueda vacío, la búsqueda lista las páginas que abriste hace poco, las acciones y los productos.

## Atajos de teclado

Pulsa `?` en cualquier parte del panel para ver todos los atajos, o abre **Ayuda** y elige **Atajos de teclado**. En un Mac, `Mod` es la tecla Comando; en Windows y Linux, es Ctrl.

| Teclas | Qué hacen |
| --- | --- |
| `Mod` + `K` | Abrir la paleta de comandos: buscar cualquier página, ajuste o acción. |
| `Mod` + `I` | Preguntar a la IA sobre lo que estás viendo. |
| `/` | Buscar en la lista de esta página. |
| `?` | Mostrar los atajos de teclado. |
| `Esc` | Cerrar un cuadro de diálogo o un panel. |

### Ir a un producto

Pulsa `g` y luego una letra para ir directamente a un producto. Pulsa la letra en los 1,5 segundos siguientes a `g`.

| Teclas | Va a |
| --- | --- |
| `g` luego `h` | Inicio |
| `g` luego `m` | Monitores |
| `g` luego `i` | Incidentes |
| `g` luego `a` | Alertas |
| `g` luego `o` | Guardia |
| `g` luego `s` | Páginas de estado |
| `g` luego `e` | Mantenimiento programado |
| `g` luego `d` | Paneles |
| `g` luego `l` | Registros |
| `g` luego `t` | Trazas |
| `g` luego `p` | Ajustes del proyecto |

Los atajos no te estorban. `?`, `/` y `g` no hacen nada mientras escribes en un campo, y nada te saca de la página mientras hay un cuadro de diálogo abierto, así que una tecla pulsada sin querer no puede hacerte perder un formulario a medio rellenar. Cualquier otro producto está a una búsqueda de distancia con `Mod` + `K`.

### En un incidente, una alerta o un episodio

Estas teclas funcionan en la página de un incidente, de una alerta o de uno de sus episodios. Hacen lo mismo que los botones de su cabecera y preguntan antes de cambiar nada.

| Teclas | Qué hacen |
| --- | --- |
| `a` | Reconocerlo. |
| `n` | Pasarlo al siguiente estado. |
| `r` | Resolverlo. |
| `u` | Publicar una actualización. |

## Próximos pasos

:::cards
- [Inicio rápido](/docs/introduction/quickstart): Recorrer la lista de bienvenida, paso a paso.
- [Su cuenta](/docs/introduction/your-account): Tu perfil, la seguridad de tu inicio de sesión, el idioma y el tema.
- [Preguntar a la IA](/docs/ai/ask-ai): Lo que la IA puede responder y hacer por ti.
- [Conceptos básicos](/docs/introduction/core-concepts): Qué son los monitores, los incidentes, las alertas y las guardias.
:::
