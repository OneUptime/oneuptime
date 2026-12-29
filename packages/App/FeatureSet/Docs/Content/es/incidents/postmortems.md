# Informes post mortem

Un post mortem es el informe posterior a un incidente: qué pasó, por qué, qué les costó a sus usuarios y qué cambia a partir de ahora. En OneUptime se escribe en el propio incidente. Su equipo lo escribe en conjunto: todos los que lo tienen abierto ven cada cambio mientras se escribe, y pueden comentar sus palabras y mencionar a las personas que necesita. Puede partir de su propia plantilla o de un borrador de OneUptime AI, y puede publicarse en su página de estado como la última actualización del incidente. Cada post mortem tiene además un estado, y **Incidentes → Informes post mortem** reúne el post mortem de cada incidente, para que vea cuáles siguen pendientes.

:::cards
- [Escribir un post mortem](#escribir-un-post-mortem): En la página Post mortem del incidente, en equipo y en directo.
- [Comentar y mencionar a personas](#comentar-y-mencionar-a-personas): Debatir sus palabras y sumar a las personas que necesita.
- [Historial de versiones](#historial-de-versiones): Cada versión anterior, para comparar y restaurar.
- [Partir de una plantilla o de un borrador de IA](#partir-de-una-plantilla-o-de-un-borrador-de-ia): Su esquema, o uno que rellena OneUptime AI.
- [Publicarlo en su página de estado](#publicarlo-en-su-página-de-estado): Mostrarlo a los clientes y avisar a los suscriptores una vez.
- [Seguir en qué punto está cada post mortem](#seguir-en-qué-punto-está-cada-post-mortem): No iniciado, Borrador, Completado o un estado propio.
- [Ver todos los post mortem](#ver-todos-los-post-mortem): Filtrar por propietario, gravedad y estado para encontrar los pendientes.
- [Controlar las acciones de seguimiento](#controlar-las-acciones-de-seguimiento): Lo que hará el equipo, quién es el propietario de cada una y en qué se convirtió.
- [Post mortem de los episodios](#post-mortem-de-los-episodios): Un solo informe para un grupo de incidentes.
:::

## Cómo se construye un post mortem

Un post mortem tiene tres partes, todas en el incidente: lo que dice, que su equipo escribe en conjunto y OneUptime guarda como la nota de post mortem del incidente, en Markdown; sus adjuntos, como capturas de pantalla e informes; y si aparece en su página de estado. Están en la página **Post mortem** del incidente, en **Investigación** dentro de su menú lateral. Lo que dice está en la tarjeta **Post mortem**, con sus comentarios y sus versiones anteriores; sus adjuntos y la página de estado están en la tarjeta **Publicación**, debajo de ella. Un post mortem tiene además un estado, que dice hasta dónde ha llegado, y propietarios: los del incidente.

```mermaid title="De un incidente resuelto a un post mortem publicado"
flowchart TB
    R["El incidente se resuelve"] --> A["OneUptime AI lo redacta,<br/>si los borradores<br/>están activados"]
    R --> W["O lo empieza usted: en<br/>blanco, plantilla o IA"]
    A --> E["Su equipo lo escribe<br/>en conjunto"]
    W --> E
    E --> P{"¿Publicarlo en la<br/>página de estado?"}
    P -->|"Sí"| S["La página de estado<br/>lo muestra"]
    S --> N["Los suscriptores reciben<br/>un único aviso"]
    P -->|"No"| K["Se queda en su equipo"]
```

## Escribir un post mortem

:::steps
### Abrir el post mortem

Abra el incidente y haga clic en **Post mortem**, en **Investigación** dentro de su menú lateral. La tarjeta **Post mortem** muestra el **Estado** y los **Propietarios** del post mortem y, debajo de ellos, los datos a partir de los que se escribe, tomados del incidente: su **Gravedad**, cuándo empezó (**Iniciado**), su **Tiempo hasta el reconocimiento** y su **Tiempo hasta la resolución**. Mientras el incidente sigue abierto, esos datos también muestran cuánto ha durado hasta ahora (**Duró**). Una vez resuelto el incidente, solo muestran **Duró** si se reabrió y se volvió a resolver, porque, si no, esa duración coincide con el tiempo hasta la resolución. **Añadir propietarios**, junto a los propietarios, convierte allí mismo a una persona o un equipo de su proyecto en propietario del incidente.

### Empezar a escribir

Haga clic dentro del post mortem, debajo de los datos, y escriba. Seleccione palabras para darles formato: un menú encima de ellas, o debajo en una pantalla táctil, ofrece **Negrita**, **Cursiva**, **Tachado**, **Código** y **Enlace**. Los encabezados, las listas, las listas de tareas, las tablas y las citas son bloques. Escriba `/` para añadir un bloque: **Cronología del incidente** inserta los cambios de estado y las notas del incidente como una tabla, del más antiguo al más reciente, y **Secciones del post mortem**, las secciones que responde un post mortem, desde el resumen hasta las lecciones aprendidas, cada una con una línea que dice qué va en ella. Mientras el post mortem está vacío, **Empezar con**, debajo de él, ofrece lo mismo, además de una plantilla o un borrador de OneUptime AI: consulte [Partir de una plantilla o de un borrador de IA](#partir-de-una-plantilla-o-de-un-borrador-de-ia).

Para seguir un enlace, haga clic en él: una tarjeta debajo muestra adónde lleva, y un clic en la dirección lo abre en una pestaña nueva. Junto a la dirección, **Editar enlace** cambia adónde lleva y **Quitar enlace** deja sus palabras como texto sin formato. Ctrl+clic (⌘+clic en un Mac) o un clic con el botón central abre un enlace al instante, igual que Alt+Enter (⌥↵ en un Mac) con el cursor dentro del enlace. Quien solo puede leer el post mortem abre un enlace con un clic.

### Escribirlo en equipo

Todos los que tienen el post mortem abierto pueden escribirlo a la vez: cada cambio aparece para los demás mientras se escribe, con el cursor y el nombre de quien escribe. La cabecera de la tarjeta muestra quién más lo tiene abierto y si sus cambios se conservan: **Guardando…** y después **Guardado**.

### Añadir imágenes

Pegue una captura de pantalla donde corresponda, o arrastre hasta allí imágenes desde su ordenador. También puede escribir `/` y elegir **Subir imagen**. Una imagen puede ocupar hasta 10 MB. Los demás la ven unos segundos después de que se haya subido. Haga clic en una imagen para cambiar su tamaño o quitarla.

Todos los que pueden leer el post mortem ven sus imágenes: su equipo y, una vez que el post mortem está publicado allí, los visitantes de su página de estado.

### Adjuntar archivos

Los informes, las cronologías y otros archivos van en la tarjeta **Publicación**, debajo del post mortem: haga clic en **Editar publicación**, añádalos en **Adjuntos del análisis post mortem** y haga clic en **Guardar cambios**.
:::

No hay botón de guardar: cada cambio se conserva mientras se escribe. La nota de post mortem del incidente se actualiza tres segundos después de cada pausa al escribir, y al menos cada 20 segundos mientras se sigue escribiendo, para que la página de estado, OneUptime AI y la API lean lo que escribió su equipo. Las primeras palabras pasan el estado del post mortem de **No iniciado** a **Borrador**: consulte [Cómo avanza un post mortem](#cómo-avanza-un-post-mortem).

Una sesión de edición termina cuando nadie ha editado el post mortem durante dos minutos. Una sesión que lo cambió queda registrada una vez en el feed del incidente, con el post mortem tal como está en ese momento, y se publica en el canal de Slack o de Microsoft Teams del incidente si tiene uno. También se conserva como versión: consulte [Historial de versiones](#historial-de-versiones). Mientras el post mortem no esté publicado, ningún suscriptor de la página de estado sabe de él. The entry is one line with a link to the postmortem, rather than the postmortem itself.

Escribir un post mortem requiere el rol Propietario del proyecto, Administrador del proyecto, Miembro del proyecto, Administrador de incidentes o Miembro de incidentes, o un rol personalizado con el permiso Edit Incident. Quien puede leer el incidente puede leer su post mortem. Quien no puede escribirlo ve **Solo lectura** en la cabecera de la tarjeta, y el post mortem tal como está escrito.

Para escribir sin nada más en la pantalla, haga clic en **Pantalla completa**, el botón cuadrado junto a **⋯** en la cabecera de la tarjeta, o en el menú **⋯**. El post mortem ocupa entonces la ventana, bajo una barra que nombra el incidente y mantiene a la vista quién más lo tiene abierto, si sus cambios se conservan, los comentarios y el menú **⋯**. En una pantalla ancha, los comentarios se quedan junto al post mortem y se desplazan con él. Nada se vuelve a abrir al entrar ni al salir: las palabras que estaba leyendo se quedan donde estaban, y también un comentario que estaba escribiendo. **Salir de pantalla completa**, o Esc, lo devuelve a la página; un Esc que cierra un menú, un diálogo o la lista `/` solo hace eso. Quien puede leer el post mortem puede leerlo en pantalla completa.

## Comentar y mencionar a personas

Debata el post mortem donde se escribe. **Comentarios**, junto al post mortem en una pantalla ancha y debajo de él en las demás, muestra los hilos abiertos: primero los que tratan palabras del post mortem, en el orden en que aparecen esas palabras, y después los del post mortem completo. Este panel aparece mientras haya hilos abiertos, y el botón de la cabecera de la tarjeta que los cuenta, **Mostrar comentarios** u **Ocultar comentarios**, lo muestra y lo oculta.

Junto a un post mortem largo, los comentarios se desplazan a medida que lee: los hilos sobre el texto que está en pantalla quedan a la vista, con una línea en su borde. Si desplaza los comentarios o abre un hilo, se quedan donde están hasta que vuelva a desplazar el post mortem; una respuesta que esté escribiendo sigue a la vista hasta que la publique. **3 hilos más arriba** y **4 hilos más abajo**, encima y debajo de la lista, cuentan los hilos abiertos que no se ven, y un clic lleva a ellos.

- Para comentar unas palabras, selecciónelas y haga clic en **Comentario** en el menú que aparece encima de ellas. Las palabras siguen resaltadas mientras el hilo está abierto: haga clic en ellas para abrir el hilo, o haga clic en el hilo para encontrarlas: aparecen en pantalla y se iluminan un momento.
- Para comentar el post mortem completo, haga clic en **Comentar el post mortem**, el botón + de la parte superior de **Comentarios**. En un post mortem que todavía nadie ha comentado, **Mostrar comentarios** abre **Comentarios** con el cuadro de texto para el primer comentario.
- **Respuesta**, debajo de un hilo, sirve para responderlo, y **Resolver**, la marca de verificación de su primer comentario, lo cierra. **Mostrar hilos resueltos** muestra los cerrados, cada uno con quién lo resolvió, y **Reabrir**, donde estaba **Resolver**, vuelve a abrir uno.
- En el menú **⋯** de un comentario, su autor puede cambiarlo con **Editar**, y su autor, un Propietario del proyecto o un Administrador del proyecto pueden borrarlo con **Eliminar**. Eliminar el comentario que inicia un hilo elimina también sus respuestas.

Para mencionar a alguien, escriba `@` y parte de su nombre, en el post mortem o en un comentario, y elija a la persona entre las del proyecto. Se le avisa por correo electrónico y notificación push, con las palabras que rodean la mención y un enlace al post mortem, salvo que cambie su ajuste **Mencionado en un post mortem** en **Ajustes de usuario → Ajustes de notificaciones**, en la pestaña **Incidentes**.

- Un comentario avisa a las personas que menciona en menos de un minuto, a cada una una sola vez, aunque se edite después.
- El post mortem les avisa cuando termina su sesión de edición, así que un nombre escrito y borrado de nuevo no avisa a nadie, y a quien ya mencionaba antes no se le vuelve a avisar. The message names the person who mentioned them, even when others edited the postmortem after them.
- Solo se avisa a los miembros del proyecto que pueden leer el incidente, nunca a la persona que los mencionó.

Comentar requiere el rol Propietario del proyecto, Administrador del proyecto, Miembro del proyecto, Administrador de incidentes o Miembro de incidentes, o un rol personalizado con el permiso correspondiente sobre los comentarios de post mortem: Create Postmortem Comment para comentar y responder, Edit Postmortem Comment para editar sus propios comentarios y para resolver o reabrir hilos, y Delete Postmortem Comment para eliminar los suyos. Leer los comentarios requiere lo mismo que leer el incidente. Igual que el incidente, los comentarios de un incidente privado solo son visibles para sus usuarios propietarios, los miembros de sus equipos propietarios, los Administradores del proyecto y los Propietarios del proyecto.

## Historial de versiones

**Historial de versiones**, en el menú **⋯** de la tarjeta **Post mortem**, muestra las versiones anteriores del post mortem, de la más reciente a la más antigua:

- una cada vez que termina una sesión de edición que lo cambió, con la hora en que terminó y quién lo editó por última vez;
- una marcada como **Antes de ser reemplazado** cada vez que una plantilla, un borrador de IA o una restauración reemplazó lo que decía;
- las que guardó su equipo. Para guardar una, escriba un nombre encima de **Guardar versión**, como **Enviado al cliente**, y haga clic en el botón: la versión conserva el post mortem tal como está ahora.

Haga clic en una versión para leerla: **Cambios desde entonces** muestra las líneas añadidas y eliminadas desde entonces, y **Tal como estaba** muestra la versión tal como era. **Restaurar esta versión** deja el post mortem como estaba, para todos los que lo escriben. Lo que decía justo antes se conserva primero como versión, así que una restauración también se puede deshacer.

Para llevar el post mortem a otro sitio, abra ese mismo menú **⋯**: **Copiar como Markdown** lo copia tal como está ahora, **Descargar Markdown** lo guarda como un archivo con el nombre del incidente, por ejemplo `incident-42-postmortem.md`, e **Imprimir o guardar como PDF** abre el cuadro de diálogo de impresión de su navegador, donde puede imprimirlo o guardarlo como PDF. Solo se imprime el post mortem: el nombre del incidente y los datos a partir de los que está escrito, y después lo que dice, sin sus comentarios. Imprimir la página desde su navegador, con Ctrl+P (⌘P en un Mac), imprime lo mismo. Quien puede leer el post mortem puede hacer las tres cosas.

Guardar una versión requiere el rol Propietario del proyecto, Administrador del proyecto, Miembro del proyecto, Administrador de incidentes o Miembro de incidentes, o un rol personalizado con el permiso Create Postmortem Version, y restaurar una requiere además poder escribir el post mortem. Leer las versiones requiere lo mismo que leer el incidente. Una versión nunca cambia, y solo los Propietarios del proyecto y los Administradores del proyecto pueden eliminar una, a través de la API.

## Partir de una plantilla o de un borrador de IA

**Aplicar plantilla** y **Generar con IA** rellenan el post mortem por usted. Están en el menú **⋯** de la tarjeta **Post mortem**, y en **Empezar con**, debajo del post mortem, mientras está vacío: **Aplicar plantilla** en cuanto el proyecto tiene una plantilla de post mortem, y **Generar con IA** mientras la IA está activada para el proyecto. Un post mortem vacío recibe la plantilla o el borrador al instante, para todos los que lo escriben: léalo y cámbielo como haría con sus propias palabras. Uno ya escrito pregunta primero, con **¿Reemplazar el post mortem?**: **Reemplazar** reemplaza lo que dice para todos los que lo escriben, y conserva lo que decía en su historial de versiones, marcado como **Antes de ser reemplazado**, para que pueda restaurarlo. Consulte [Historial de versiones](#historial-de-versiones).

### Aplicar una plantilla

**Aplicar plantilla** aparece en cuanto el proyecto tiene una plantilla de post mortem. Las plantillas se crean en **Incidentes → Ajustes → Plantillas y notas → Plantillas de post mortem**: consulte [Plantillas de post mortem](/docs/incidents/settings#plantillas-de-post-mortem). En OneUptime Cloud, las plantillas requieren el plan Growth.

Haga clic en **Aplicar plantilla**, elija una en **Seleccionar plantilla** dentro del diálogo **Aplicar plantilla de análisis post mortem** y haga clic en **Aplicar plantilla**. Si el proyecto solo tiene una plantilla, ya aparece elegida.

### Generarlo con IA

Haga clic en **Generar con IA**. El diálogo **Generar post mortem con IA** ofrece un esquema en **Seleccionar plantilla**: **Standard Postmortem**, **Detailed Technical Postmortem** o **Brief Postmortem**, y después sus propias plantillas de post mortem. **Vista previa de la plantilla** muestra el esquema, y puede cambiarlo antes de generar.

Haga clic en **Generar con IA** al final del diálogo. OneUptime AI lee el incidente (su descripción, su causa raíz y su remediación, su cronología de estados, sus notas públicas y privadas, los mensajes de su canal de Slack o de Microsoft Teams, y lo que se dijo en [sus llamadas](/docs/workspace-connections/video-calls#transcripciones-de-llamadas)) y escribe el post mortem con su esquema. Entra en el post mortem igual que una plantilla.

Generarlo requiere que la IA esté activada para el proyecto, en **Ajustes del proyecto → IA → Funciones de IA**, y un proveedor de LLM: consulte [Proveedores de LLM](/docs/ai/llm-provider). También requiere el rol Propietario del proyecto, Administrador del proyecto, Miembro del proyecto, Administrador de incidentes o Miembro de incidentes, o un rol personalizado con el permiso Edit Incident: quien puede escribir el post mortem también puede generarlo.

### Dejar que OneUptime AI lo redacte cuando se resuelve un incidente

Con **Redactar un post mortem cuando se resuelve un incidente** activado, OneUptime AI redacta el post mortem cada vez que se resuelve un incidente, lo guarda como nota y lo publica en el feed del incidente para que su equipo lo revise. El interruptor está en **Incidentes → IA → Ajustes**, y viene activado en los proyectos nuevos.

- Nunca sustituye una nota que ya está escrita.
- Nunca escribe en un post mortem ya publicado, donde el borrador llegaría a la página de estado sin revisar.
- Si su equipo escribe o publica el post mortem mientras se prepara el borrador, el post mortem queda como está. El borrador se conserva en su [historial de versiones](#historial-de-versiones) como **Draft by OneUptime AI**, para leerlo o restaurarlo, y el feed del incidente lo indica.
- Requiere que la IA esté activada para el proyecto, y se detiene durante el día en cuanto el proyecto alcanza sus límites diarios de IA. Consulte [Post mortem automático](/docs/ai/ai-sre#post-mortem-automático).
- Si la transcripción de la llamada del incidente aún está en camino cuando se resuelve el incidente, espera a que OneUptime AI la lea, para que el borrador recoja lo que se dijo en la llamada: hasta seis horas mientras el proveedor prepara la transcripción. Consulte [Grabar y transcribir cada llamada](/docs/workspace-connections/video-calls#grabar-y-transcribir-cada-llamada).

#### Elegir qué incidentes reciben un borrador, y su plantilla

Sin reglas, cada incidente resuelto recibe un borrador, con el esquema estándar de OneUptime AI. Las **Reglas de post mortem**, en **Más ajustes** de la misma página, cambian eso:

- Una regla coincide con **Todos los incidentes**, o con **Solo los incidentes que cumplen las condiciones** sobre monitores, gravedades, etiquetas, etiquetas de monitor, título y descripción, como hace una regla de IA.
- Sus **Plantillas** son las plantillas de post mortem que puede seguir el borrador. Sin ninguna, el borrador sigue el esquema estándar; con una, esa plantilla; con varias, la que OneUptime AI considera que mejor se ajusta al incidente. La publicación del borrador en el feed nombra la plantilla que siguió.
- Su **Proveedor de LLM**, en **Más campos**, es el proveedor con el que OneUptime AI escribe el borrador y elige su plantilla. Si no se elige ninguno, es el proveedor predeterminado del proyecto o, si no hay, el global. La publicación del borrador en el feed nombra el proveedor que eligió una regla, o el que se usó en su lugar y por qué. Consulte [Qué proveedor de LLM usa una regla](/docs/ai/ai-sre#qué-proveedor-de-llm-usa-una-regla).
- Decide la primera regla habilitada que coincide con el incidente, empezando por arriba de la lista: arrastre una regla para cambiar su posición. Un incidente con el que no coincide ninguna regla no recibe borrador, y tampoco ningún incidente mientras no se puedan leer las reglas.
- **Redactar un post mortem cuando se resuelve un incidente** sigue siendo el único interruptor que desactiva los borradores. Las reglas solo deciden los borradores que OneUptime AI escribe por su cuenta: **Generar con IA** ofrece todos los esquemas, digan lo que digan.
- Crear, editar y reordenar reglas requiere el rol Propietario del proyecto o Administrador del proyecto. En OneUptime Cloud, las plantillas requieren el plan Growth: por debajo de él, las reglas siguen decidiendo qué incidentes reciben un borrador, y cada borrador sigue el esquema estándar.

## Publicarlo en su página de estado

Un post mortem publicado es la última actualización del incidente para sus clientes: la página de estado muestra la nota, destacada en la cronología del incidente, con sus adjuntos para descargar. Mientras está publicado, lo que escribe su equipo también llega a la página de estado, unos segundos después de cada pausa al escribir.

:::steps
### Hacer clic en Editar publicación

En la tarjeta **Publicación**, debajo del post mortem, haga clic en **Editar publicación**. El diálogo lo pide todo en una sola página: **Adjuntos del análisis post mortem** y después **Publicar en la página de estado**, que empieza desactivado, así que el post mortem se queda en su equipo.

### Activar Publicar en la página de estado

Active **Publicar en la página de estado**. Aparecen dos campos más: **Notificar a los suscriptores**, que está activado, y **Análisis post mortem publicado el**, que marca el momento actual.

### Decidir a quién se avisa y cuándo aparece

Desactive **Notificar a los suscriptores** para publicar sin avisar a los suscriptores. Cambie **Análisis post mortem publicado el** para mostrar otra hora junto al post mortem.

### Publicarlo

Haga clic en **Guardar cambios**. La tarjeta muestra ahora **¿Análisis post mortem visible en la página de estado?**, **Notificar a los suscriptores**, **Estado de notificación del suscriptor** y **Análisis post mortem publicado el**.
:::

Lo que decide si los clientes lo ven y si se enteran:

- **El incidente debe estar en la página de estado.** Una página de estado solo muestra un post mortem en un incidente que muestra: **Visible en la página de estado** activado, y el incidente no privado.
- **La nota debe decir algo.** Un post mortem publicado con la nota vacía no se muestra, y no se avisa a nadie.
- **Los suscriptores reciben un único aviso**, la primera vez que la página de estado muestra el post mortem. Guardarlo de nuevo, o editarlo mientras está publicado, actualiza la página sin avisar a nadie. Retirarlo y volver a publicarlo les avisa de nuevo. Uno publicado mientras su incidente está oculto se envía cuando el incidente se hace visible.
- **Notificar a los suscriptores se lee cuando sale la notificación.** Activarlo después de publicar el post mortem no envía nada.

**Estado de notificación del suscriptor** muestra si la notificación salió, y ofrece **Reintentar** cuando falló. Consulte [El post mortem](/docs/status-pages/subscribers#el-análisis-post-mortem) para cada caso, y [Reintentar y reenviar](/docs/status-pages/subscribers#reintentar-y-reenviar).

**Análisis post mortem publicado el** es también el momento en que el post mortem cuenta como publicado para la medición **Tiempo hasta el post mortem**: consulte [Mediciones predefinidas](/docs/incidents/settings#mediciones-listas-para-usar).

## Seguir en qué punto está cada post mortem

El post mortem de cada incidente está en uno de los estados de post mortem del proyecto, que se muestra en **Estado** en la parte superior de su tarjeta **Post mortem**. Un proyecto nuevo tiene cuatro. Un post mortem en **No iniciado** o **Borrador** sigue pendiente; uno en **Completado** o **No necesario**, no:

| Estado | Qué significa | Sigue pendiente |
| --- | --- | --- |
| **No iniciado** | Nadie ha escrito todavía este post mortem. | Sí |
| **Borrador** | El post mortem se está escribiendo. | Sí |
| **Completado** | El post mortem está escrito y terminado. | No |
| **No necesario** | Este incidente no necesita un post mortem. | No |

### Cómo avanza un post mortem

OneUptime mueve un post mortem por sí mismo en tres momentos:

- El post mortem de un incidente nuevo empieza en **No iniciado**, o en **Borrador** cuando el incidente se declara con una nota, o en **Completado** cuando esa nota se publica a la vez.
- La primera nota de un post mortem en **No iniciado** lo mueve a **Borrador**, tanto si alguien la escribe como si aplica una plantilla o la redacta OneUptime AI.
- Publicarlo en la página de estado lo mueve a **Completado**, salvo que ya esté terminado.

Nunca retrocede: vaciar la nota, o retirar el post mortem de la página de estado, deja su estado donde está. Un estado que alguien elige en el mismo guardado siempre se mantiene.

### Moverlo usted mismo

Haga clic en el estado, en la página **Post mortem** del incidente o en su fila de la lista de post mortem, y elija uno en **Mover el post mortem a**. El post mortem se mueve al instante. Mover un post mortem requiere los roles que lo escriben, y cualquiera que pueda leer el incidente ve en qué punto está su post mortem.

### Adaptar los estados a su proceso

Si su proceso tiene un paso propio, como una revisión, añada un estado para él. Abra **Incidentes → Ajustes → Plantillas y notas → Estados de post mortem**, haga clic en **Crear Estado del post mortem** y dele un nombre, como **En revisión**, un color y una descripción. Un estado nuevo se coloca justo encima de **Completado**; arrastre un estado para cambiar su posición. En OneUptime Cloud, añadir o cambiar un estado requiere el plan **Growth** o superior.

La posición de un estado decide cómo cuenta, y se muestra en **Cuenta como**: por encima de **Borrador**, **No iniciado**; desde **Borrador** hacia abajo, **En curso**; desde **Completado** hacia abajo, **Hecho**, y ya no queda pendiente. **En revisión**, entre ambos, sigue pendiente; **No necesario**, debajo de **Completado**, no.

**No iniciado**, **Borrador** y **Completado** son predefinidos, porque OneUptime mueve los post mortem a ellos: puede cambiarles el nombre y el color, pero no eliminarlos ni archivarlos, y conservan su orden. Archive un estado que ya no use desde el menú **⋯** de su fila: nadie puede volver a mover un post mortem a él, los post mortem que tiene siguen ahí hasta que alguien los mueva, y la lista sigue filtrando por él. **Estados de post mortem archivados**, plegado bajo la tabla, los muestra, con **Desarchivar** para recuperar uno. Crear, editar y eliminar estados requiere el rol Propietario del proyecto, Administrador del proyecto o Administrador de incidentes, o un rol personalizado con el permiso correspondiente sobre los estados de post mortem.

## Ver todos los post mortem

**Incidentes → Informes post mortem** reúne el post mortem de cada incidente del proyecto, el más reciente primero, con las columnas **Incidente**, **Título**, **Estado del post mortem**, **Gravedad**, **Propietarios** y **Declarado**. **Ver** en una fila abre la página **Post mortem** del incidente.

Encima de la lista, un mosaico por estado cuenta los post mortem que tiene. Haga clic en un mosaico para ver solo esos, y vuelva a hacer clic para verlos todos.

Filtre la lista con los chips de encima: **Propietario**, una persona o un equipo; **Gravedad**; **Estado del post mortem**; **Estado del incidente**; **Etiquetas**; y **Recursos afectados**. Para ver qué post mortem debe todavía un equipo de sus incidentes más graves, elija el equipo en **Propietario**, la gravedad en **Gravedad**, y **No iniciado** y **Borrador** en **Estado del post mortem**. Los filtros se guardan en la dirección de la página, así que puede guardar la lista en marcadores o compartirla.

Para cambiar muchos a la vez, selecciónelos y abra **Acciones masivas**: **Cambiar estado del post mortem** los mueve todos a un mismo estado, como **No necesario** para los incidentes que no lo necesitan, y **Añadir propietario** y **Quitar propietario** cambian sus propietarios.

## Controlar las acciones de seguimiento

Las acciones de seguimiento de un post mortem son lo que su equipo hará para que el incidente no vuelva a ocurrir. Cada una es un registro en el incidente, con un propietario, una prioridad, una fecha de vencimiento y un estado, para que ninguna se quede en una línea de la nota a la que nadie da seguimiento. La tarjeta **Acciones de seguimiento** está debajo de la tarjeta **Post mortem**, en la página **Post mortem** del incidente.

- Para añadir una, escríbala en la línea que hay debajo de la lista y haga clic en **Añadir acción**.
- Para darle un propietario, elija **Asignarme** o **Asignar a otra persona** en su menú **⋯**.
- Para darle una fecha de vencimiento, elija **Editar acción** en su menú **⋯** y fije su **Fecha de vencimiento**. Una acción abierta cuya fecha de vencimiento ya pasó indica en rojo que está vencida.
- Para indicar cuáles importan más, fije su **Prioridad** en el mismo cuadro de diálogo: **Alta**, **Media** o **Baja**. Es opcional.
- Para indicar dónde se sigue el trabajo, por ejemplo en un ticket de Jira o ServiceNow, ponga su dirección en **Enlace**, en el mismo cuadro de diálogo. La acción la muestra entonces como un enlace que se abre en una pestaña nueva. [Un flujo de trabajo puede rellenarlo](#mantener-jira-o-servicenow-al-día).
- Para cerrar una, marque su casilla cuando esté hecha. **Marcar como «No se hará»** en su menú **⋯** la cierra cuando el equipo decide no hacerla, y **Reabrir** la vuelve a abrir. Cada acción cerrada indica quién la cerró y cuándo.

La tarjeta indica cuántas están hechas, sin contar las marcadas como **No se hará**. Añadir, cerrar y reasignar una acción queda registrado en el feed del incidente.

### Controlar las acciones que enumera la nota

El borrador de OneUptime AI y todas las plantillas de post mortem terminan con una sección de acciones de seguimiento: una lista de verificación, o una tabla con las columnas `Owner`, `Priority` y `Due Date`. Cuando la nota tiene una, la tarjeta nombra los puntos que el incidente aún no controla, con un botón para controlarlos todos. Cada uno se convierte en una acción de seguimiento:

- una casilla marcada se registra como hecha;
- una fecha de vencimiento que la nota escribe como fecha, por ejemplo 2026-11-20, pasa a ser su fecha de vencimiento, en su zona horaria;
- una prioridad `High`, `Medium` o `Low` pasa a ser su prioridad, y el primer enlace que contiene pasa a ser su enlace;
- un punto que ya se controla, según su título, se omite, así que volver a hacerlo no añade nada.

El encabezado de la sección puede ser `Action Items`, `Follow-ups`, `Next Steps` o `How We Prevent It`, o las mismas palabras en otro de los idiomas del panel.

### Convertir una acción en un pull request, una prueba o un monitor

Cada acción abierta puede convertirse en lo que pide, desde su menú **⋯**:

| Acción | Qué ocurre |
| --- | --- |
| **Abrir una pull request con IA** | OneUptime AI hace el cambio en un repositorio que usted elige y abre un pull request para revisarlo. El incidente y su post mortem acompañan la solicitud. |
| **Escribir una prueba con IA** | OneUptime AI escribe una prueba que habría detectado el incidente, en el propio framework de pruebas del repositorio, y abre un pull request con ella. |
| **Crear monitor** | **Crear monitor** se abre con el nombre de la acción. Una vez creado el monitor, la acción lo nombra y queda hecha. |

La acción muestra después en qué se convirtió: la fase de su tarea, como **Tarea en curso** o **Pull request abierta**, enlazada a la tarea en [Código](/docs/ai/ai-agent), y su pull request; o el monitor. Cuando se fusiona el pull request, la acción queda hecha por sí sola, y el feed del incidente lo indica.

Las dos acciones de IA necesitan que la IA esté activada para el proyecto y un repositorio en el que OneUptime AI pueda trabajar. Si no hay ninguno conectado, el menú ofrece **Conectar un repositorio** en su lugar. Pedirlas requiere lo mismo que pedir algo en Código, además del permiso para editar la acción.

En un incidente privado, la tarea y su pull request solo las leen quienes pueden leer el incidente. La petición nombra el incidente solo por su número y pide a OneUptime AI que lo deje fuera del pull request, que lee cualquiera con acceso al repositorio.

### Ver todas las acciones de seguimiento

**Incidentes → Acciones de seguimiento** reúne las acciones de seguimiento de todos los post mortem del proyecto, primero la que vence antes, con el incidente, el propietario, la prioridad, la fecha de vencimiento, el estado y el enlace de cada una. Haga clic en la columna **Prioridad** para poner arriba las más importantes. Filtre la lista por **Estado**, **Propietario**, **Prioridad** y **Fecha de vencimiento**, y **Ver** en una fila abre la página **Post mortem** del incidente.

Leer las acciones de seguimiento requiere lo mismo que leer el incidente. Añadirlas, cambiarlas y eliminarlas requiere el rol Propietario del proyecto, Administrador del proyecto, Miembro del proyecto, Administrador de incidentes o Miembro de incidentes, o un rol personalizado con el permiso correspondiente sobre las acciones de seguimiento. Igual que el incidente, las acciones de seguimiento de un incidente privado solo son visibles para sus usuarios propietarios, los miembros de sus equipos propietarios, los Administradores del proyecto y los Propietarios del proyecto.

### Mantener Jira o ServiceNow al día

Si su equipo sigue su trabajo en otra herramienta, un [flujo de trabajo](/docs/workflows/index) abre allí un ticket por cada acción y pone la dirección del ticket en su **Enlace**. OneUptime no tiene sincronización propia: nada sale de él a menos que lo envíe un flujo de trabajo que usted active.

Para Jira, parta de dos plantillas, en **Jira** dentro del diálogo **Crear un flujo de trabajo**:

- **Create a Jira issue when a postmortem action item is added** abre una incidencia por cada acción nueva.
- **Close the postmortem action item when its Jira issue is done** cierra la acción en OneUptime cuando el trabajo está terminado en Jira.

[Plantillas para acciones de seguimiento](/docs/integrations/jira#plantillas-para-acciones-de-seguimiento) indica qué necesita cada una.

Para ServiceNow, o cualquier otra herramienta con una API, cree el flujo de trabajo con tres bloques:

1. El disparador **Al crear Acción de post mortem**. En **Campos que pasar**, haga clic en **Añadir campo** y elija lo que necesita el ticket, como **Descripción** y **Prioridad**.
2. Un bloque **Llamada a API POST (JSON)** que crea el ticket, como muestra [ServiceNow](/docs/integrations/servicenow#crear-el-registro) para un incidente. Ponga su **Identificador** en `create-ticket`.
3. Un bloque **Actualizar Acción de post mortem (individual)** que devuelve la dirección del ticket. Ponga su **Consulta** en `{"_id": "{{local.components.incident-postmortem-action-item-on-create-1.returnValues.model._id}}"}`, y sus **Datos (objeto JSON)** en:

   ```json
   {
     "link": "https://your-instance.service-now.com/incident.do?sys_id={{local.components.create-ticket.returnValues.response-body.result.sys_id}}"
   }
   ```

Para cerrar la acción desde la otra herramienta, haga que esta llame a un segundo flujo de trabajo con un disparador **Webhook**, que encuentra la acción por su `link`, como hace la segunda plantilla de Jira.

Ningún flujo de trabajo se inicia con las acciones de seguimiento de un incidente privado, así que se quedan en OneUptime.

## Post mortem de los episodios

Un episodio de incidentes también tiene una página **Post mortem**, en **Investigación**: un solo informe para todos los incidentes del episodio. Haga clic en **Editar análisis post mortem** para escribirlo, y en **Guardar cambios** para guardarlo: el post mortem de un episodio se escribe en un diálogo, no en conjunto, y no tiene comentarios ni historial de versiones. **Aplicar plantilla** y **Generar con IA**, en su tarjeta, abren ese diálogo con el post mortem rellenado, para leerlo y cambiarlo antes de guardarlo, y la IA lee el episodio y sus incidentes miembros.

El post mortem de un episodio es solo la nota: no tiene adjuntos, y ninguna página de estado lo muestra. OneUptime AI no redacta uno por sí mismo cuando se resuelve un episodio. Generarlo requiere el rol Propietario del proyecto, Administrador del proyecto, Miembro del proyecto, Administrador de incidentes o Miembro de incidentes, o un rol personalizado con el permiso Edit Incident Episode. Tampoco tiene estado, y la lista de post mortem no lo incluye.

Las alertas y los eventos de mantenimiento no tienen post mortem.

## A través de la API

Un post mortem es un conjunto de campos del incidente, que se leen y escriben a través de `/api/incident` como el resto del incidente:

| Campo | Qué es |
| --- | --- |
| `postmortemNote` | Lo que dice el post mortem, en Markdown, tal como lo escribió su equipo por última vez. |
| `showPostmortemOnStatusPage` | Si el post mortem está publicado en sus páginas de estado. Empieza en `false`. |
| `notifySubscribersOnPostmortemPublished` | Si se avisa a los suscriptores cuando se publica. Empieza en `true`. |
| `postmortemPostedAt` | La hora que muestra la página de estado junto a él. |
| `postmortemStatusId` | El estado del post mortem: uno de los estados del proyecto, en `/api/incident-postmortem-status`. |

Una `postmortemNote` escrita a través de la API se fusiona con el post mortem que su equipo está escribiendo: cada editor abierto la muestra al instante, y se conservan los cambios que aún no están en la nota. El feed del incidente la registra al instante.

Escribir `showPostmortemOnStatusPage` como `true` sobre una `postmortemNote` escrita publica el post mortem, igual que **Editar publicación**. Además mueve el post mortem a **Completado**, salvo que la misma escritura fije `postmortemStatusId`.

Los comentarios de un post mortem son registros propios, en `/api/incident-postmortem-comment`: cada uno con su `incidentId`, su `note`, el `threadId` del comentario al que responde, el `quotedText` sobre el que se dejó, los `mentionedUserIds` a los que avisa y, en el comentario que inicia un hilo, `isResolved`. Sus versiones están en `/api/incident-postmortem-version`: cada una con su `incidentId`, `markdown`, `name` y `kind` (`Saved`, `EditingSession` o `BeforeReplace`). Una versión que usted crea conserva el post mortem tal como está en ese momento, sea cual sea el `markdown` que envíe.

Las acciones de seguimiento de un post mortem son registros propios, en `/api/incident-postmortem-action-item`: cada una con su `incidentId`, `title`, `description`, `ownerUserId`, `priority` (`High`, `Medium` o `Low`), `dueDate`, `link` (una dirección `http` o `https`) y `status` (`Open`, `Done` o `WontDo`). Los flujos de trabajo pueden iniciarse cuando se crea, se cambia o se elimina una. Un flujo de trabajo también puede rellenar estos campos.

## Solución de problemas

:::details El post mortem indica Sin conexión o No guardada
**Sin conexión** significa que la página perdió la conexión con OneUptime. Siga escribiendo: sus cambios se quedan en la página y se envían cuando vuelve la conexión, y entonces la página vuelve a indicar **Guardado**. **No guardada** significa que OneUptime no conservó sus últimos cambios: ya no puede cambiar el post mortem, o es demasiado grande para conservarlo, y su descripción emergente indica de cuál de los dos casos se trata. Antes de salir de la página, copie lo que escribió con **Copiar como Markdown**. Un post mortem demasiado grande para conservarlo vuelve a guardarse en cuanto quita una parte.
:::

:::details Aplicar plantilla no aparece en la tarjeta
El proyecto aún no tiene una plantilla de post mortem, o su rol no puede leerlas. Cree una en **Incidentes → Ajustes → Plantillas y notas → Plantillas de post mortem**. En OneUptime Cloud, las plantillas requieren el plan Growth.
:::

:::details Generar con IA indica que la IA está desactivada, o que le falta el permiso
Active la IA en **Ajustes del proyecto → IA → Funciones de IA**. Generarlo requiere el rol Propietario del proyecto, Administrador del proyecto, Miembro del proyecto, Administrador de incidentes o Miembro de incidentes, o un rol personalizado con el permiso Edit Incident.
:::

:::details El post mortem no aparece en la página de estado
Compruebe tres cosas: **Publicar en la página de estado** está activado, la nota no está vacía, y el incidente se muestra en la página de estado (**Visible en la página de estado** activado, y no privado).
:::

:::details No se avisó a los suscriptores del post mortem
**Notificar a los suscriptores** estaba desactivado al publicarlo, o el incidente está oculto: en ese caso se envía en cuanto el incidente se hace visible. **Estado de notificación del suscriptor** en la tarjeta indica cuál fue.
:::

:::details No apareció ningún borrador de IA cuando se resolvió el incidente
El incidente ya tenía una nota, el post mortem ya estaba publicado, ninguna regla de post mortem coincidió con él, o **Redactar un post mortem cuando se resuelve un incidente** está desactivado. La IA debe estar activada para el proyecto, y el proyecto no debe haber alcanzado sus límites diarios de IA. Si la transcripción de la llamada del incidente está en camino, el borrador llega en cuanto OneUptime AI la ha leído.
:::

:::details El estado de un post mortem no cambió al escribir su nota
Solo un post mortem en **No iniciado**, o en un estado propio por encima de **Borrador**, avanza por sí mismo, con su primera nota. Uno en curso o terminado se queda donde está, igual que un estado que alguien eligió en el mismo guardado. Muévalo usted mismo desde su estado: consulte [Moverlo usted mismo](#moverlo-usted-mismo).
:::

## Próximos pasos

:::cards
- [Visión general de los incidentes](/docs/incidents/index): Las demás páginas del incidente, de la declaración a la resolución.
- [Configuración y automatización de incidentes](/docs/incidents/settings): Las plantillas de post mortem y la medición del tiempo hasta el post mortem.
- [Suscriptores y anuncios](/docs/status-pages/subscribers): Todo lo que una página de estado comunica a sus suscriptores.
- [AI SRE](/docs/ai/ai-sre): Lo que OneUptime AI hace por sí mismo después de un incidente.
:::
