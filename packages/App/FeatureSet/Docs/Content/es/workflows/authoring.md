# Crear un flujo de trabajo

Un flujo de trabajo se construye en su **Constructor**: un lienzo donde añades bloques, los conectas y rellenas sus ajustes. Esta página recorre la creación de un flujo de trabajo, cómo [añadir bloques](#añadir-bloques), [conectarlos](#conectar-bloques) y [configurarlos](#configurar-un-bloque), [pasar valores entre ellos](#usar-valores-de-bloques-anteriores) y [activar el flujo de trabajo](#activarlo).

Para crear un flujo de trabajo, abre **Flujos de trabajo** y haz clic en **Crear flujo de trabajo**. El diálogo **Crear un flujo de trabajo** te pregunta primero cómo quieres empezar y, después, un nombre. Una plantilla que necesita ajustes propios, como una URL de webhook de Slack, te los pide en un paso más y los guarda como variables del flujo de trabajo, para que puedas cambiarlos más adelante sin editar el flujo de trabajo. Una plantilla que avisa a personas pregunta en ese paso a quién avisar, eligiendo entre los usuarios, equipos, programaciones de guardia o políticas de guardia de tu proyecto.

Elige cómo empezar:

- **Empezar desde cero**, en la parte superior del diálogo, te da un lienzo vacío. La mayoría de los flujos de trabajo empiezan aquí.
- **O empieza con una plantilla** muestra unas pocas plantillas **Recomendadas**. Para las demás, elige una categoría junto al cuadro de búsqueda, como **Incidentes**, **Monitores** o **Jira**, o **Todas las plantillas**, o escribe en **Buscar plantillas…**. Todas las palabras que escribas tienen que coincidir.

Haz clic en una plantilla para ver lo que hace: su disparador, los bloques que la forman y los ajustes que te pedirá. Después haz clic en **Usar esta plantilla**, o haz doble clic en la plantilla. En el cuadro de búsqueda, las teclas de flecha eligen una plantilla e **Intro** la usa. `/` te devuelve al cuadro de búsqueda.

Los flujos de trabajo se crean desactivados, así que su disparador no los inicia hasta que los actives. Un flujo de trabajo nuevo se abre en el **Constructor**, el lienzo donde lo diseñas.

También puedes describirle un flujo de trabajo a Ask AI y dejar que lo cree por ti. Encuentra el disparador y los pasos, los configura y los conecta, y te pide que apruebes el flujo de trabajo antes de guardarlo. Un flujo de trabajo nuevo empieza desactivado: léelo en el Builder, completa las contraseñas, tokens o URL de webhook que te haya dejado, porque Ask AI nunca los pide en la conversación, y luego actívalo tú. Ask AI puede cambiar un flujo de trabajo de la misma manera. Desde la página de un flujo de trabajo, "este flujo de trabajo" significa ese. Guarda en tu nombre, así que solo puede hacer lo que tú puedes hacer en el Builder, y el Builder muestra sus cambios en cuanto se guardan. Si el flujo de trabajo se guarda mientras un cambio de Ask AI espera tu aprobación, ya sea tú en el Builder u otra persona, aprobarlo conserva lo que se guardó. Cuando los dos cambios son de pasos distintos, Ask AI hace su cambio sobre lo que se guardó y lo dice. Cuando tocan el mismo paso, no se cambia nada: Ask AI dice que el flujo de trabajo cambió y vuelve a proponer su cambio sobre el flujo de trabajo tal como está ahora. Ask AI escribe un cambio a partir del flujo de trabajo tal como lo leyó por última vez. Si el flujo de trabajo se guardó después, y el cambio desharía parte de lo que se guardó, la tarjeta lo dice antes de que lo apruebes y nombra los pasos, por ejemplo "Este cambio deshace lo que se guardó después de que la IA leyera el flujo de trabajo: Send Message to Slack." Para conservar lo que se guardó, omite el cambio y pide a Ask AI que vuelva a leer el flujo de trabajo. Mover tarjetas nunca cuenta, ni tampoco un ajuste cambiado en un paso que el cambio de Ask AI deja como está. Si Ask AI nunca leyó los pasos del flujo de trabajo, la tarjeta también lo dice. En Ejecución automática, donde nadie aprueba las acciones, Ask AI no hace ese cambio: vuelve a leer el flujo de trabajo y hace su cambio sobre el flujo de trabajo tal como está ahora.

## El lienzo

Un flujo de trabajo creado desde cero se abre con un único bloque discontinuo que dice **Elige qué inicia este flujo de trabajo**. Ese bloque es el punto de partida: haz clic en él para elegir un disparador. Un flujo de trabajo creado a partir de una plantilla se abre con sus bloques ya colocados.

Todo flujo de trabajo tiene exactamente un **disparador** en la parte superior. Todo lo demás es un **componente** que hace algo. Para cambiar el disparador, elimínalo: el marcador discontinuo vuelve a su lugar y, al hacer clic en él, puedes elegir otro. Al eliminar un bloque también se eliminan sus líneas, así que vuelve a conectar el nuevo disparador al primer bloque.

Los cambios se guardan automáticamente, un momento después de hacerlos. Una píldora en la barra de herramientas lo indica: **Guardando…** mientras el cambio está en camino, después **Guardado**. Si un cambio no se pudo guardar, la píldora dice **No se pudo guardar**, con el motivo al pasar el cursor por encima, y **Volver a intentar** al lado. Mientras tanto, tus cambios se quedan en el lienzo, y el siguiente cambio que hagas vuelve a intentarlo. Si sales de la página antes de que se guarde un cambio, primero se te pregunta. El lienzo no tiene botón de guardar ni un paso de publicación aparte. Un error también se guarda, así que el Constructor conserva cada cambio para que puedas revertirlo: consulta [Deshacer, rehacer e historial de versiones](#deshacer-rehacer-e-historial-de-versiones).

Dos personas pueden tener abierto el mismo flujo de trabajo. Si otra persona lo guarda después de que lo abrieras, en otro Constructor o a través de la API, el Constructor no guarda tu cambio encima del suyo: la píldora dice **No guardada** y un diálogo enumera lo que cambiaron. **Mostrar sus cambios** pone su versión en el lienzo y **Deshacer** recupera la tuya. **Conservar la mía** guarda tu versión, y la suya se queda en el historial de versiones. No se pierde nada, elijas lo que elijas.

## Añadir bloques

| Para añadir            | Haz clic en                                                    | Panel que se abre               |
| ---------------------- | -------------------------------------------------------------- | ------------------------------- |
| El disparador          | El bloque marcador discontinuo, o **Añadir desencadenante** en la barra de herramientas | **Añadir desencadenante**       |
| Cualquier otro bloque  | **Añadir componente**, en la barra de herramientas sobre el lienzo | **Añadir componente**        |

El botón de la barra de herramientas dice **Añadir desencadenante** mientras el flujo de trabajo no tiene disparador, y **Añadir componente** en cuanto tiene uno.

Los dos paneles se abren con los bloques que usan la mayoría de los flujos de trabajo, en **Populares**, seguidos del resto de bloques integrados. En **Recursos de OneUptime**, haz clic en un recurso como **Incidente** para ver qué puedes hacer con él; **Explorar todos los recursos** los muestra todos. O busca: escribe unas palabras, como `create incident`, y la coincidencia más cercana aparece primero. Pulsa `/` para ir al cuadro de búsqueda, las teclas de flecha para moverte por los resultados e **Intro** para añadir el bloque resaltado. Al hacer clic en un bloque, se añade.

Un bloque nuevo aparece debajo del bloque más bajo del lienzo, y un disparador nuevo ocupa el lugar del bloque discontinuo en la parte superior. El bloque nuevo queda seleccionado y, si aparece fuera de la vista, el lienzo se desplaza lo justo para mostrarlo. Sus ajustes no se abren solos: haz clic en el bloque cuando estés listo para configurarlo. Hasta que se rellenen sus ajustes obligatorios, dice **Haz clic para configurar**.

Arrastra los bloques adonde quieras; el lienzo los ajusta a una cuadrícula mientras los mueves. Las posiciones de los bloques se guardan, así que la siguiente persona ve la misma disposición que dejaste.

## Qué hay en un bloque

| Campo                                 | Qué hace                                                                                                                                                                                                                                                                                                         |
| ------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Identificador** (en **ID**)         | El ID corto que aparece en el bloque, como `log-1`. Es la forma en que otros bloques se refieren a este, así que cambiarle el nombre rompe todas las referencias `{{local.components.…}}` que apuntan a él. El encabezado del bloque es el nombre propio del componente y no se puede cambiar.                         |
| **Ajustes**                           | Lo que el bloque necesita para hacer su trabajo: una URL, un canal de Slack, el cuerpo de un mensaje. Los campos opcionales llevan la etiqueta **(Opcional)**; todo lo demás es obligatorio. Un interruptor de encendido y apagado no lleva ninguna de las dos, porque siempre tiene un valor. Los ajustes menos usados están plegados en **Más campos**, cuyo encabezado los nombra y muestra los que tienen valor. |
| **Entrada**                           | El punto del borde superior, donde llegan las líneas de los bloques anteriores. Los disparadores no tienen: nada se ejecuta antes que ellos.                                                                                                                                                                      |
| **Salidas**                           | Los puntos del borde inferior, rotulados justo encima, de donde salen las líneas hacia los bloques siguientes. Muchos bloques tienen salidas **Éxito** y **Error** separadas para que puedas tratar ambos casos.                                                                                                |

## Conectar bloques

Arrastra desde un punto de la parte inferior de un bloque hasta el punto de la parte superior del siguiente. La línea que trazas decide qué se ejecuta después.

- Si conectas desde **Éxito**, el siguiente bloque solo se ejecuta cuando el anterior funcionó.
- Si conectas desde **Error**, el siguiente bloque solo se ejecuta cuando el anterior falló.
- Si no conectas una salida, ese camino simplemente se detiene.

```mermaid title="Solo la salida que toma un bloque lleva a algún sitio"
flowchart TB
    hook["Webhook"] -->|"Salida"| check{"Si / Si no"}
    check -->|"Sí"| post["Llamada a API POST (JSON)"]
    check -->|"No"| ends(["Nada conectado, así que<br/>la ejecución termina"])
    post -->|"Éxito"| slack["Enviar mensaje a Slack"]
    post -->|"Error"| log["Registro"]
```

Puedes conectar una salida a varios bloques. Todos se ejecutan, pero uno tras otro, en una sola cola, no en paralelo. No dependas del orden entre ramas ni cuentes con que se solapen en el tiempo.

Cada bloque se ejecuta como mucho una vez por ejecución. Una línea que lleva a un bloque que ya se ejecutó — hacia arriba en el lienzo, o desde una segunda rama después de que la primera llegara a él — detiene la ejecución con un error, así que un flujo de trabajo no puede entrar en bucle.

## Configurar un bloque

Haz clic en un bloque para abrir sus ajustes en un diálogo, o llega a él con **Tab** y pulsa **Intro**. Rellena los ajustes y haz clic en **Guardar**.

Cada ajuste tiene el campo que necesita su valor:

| El ajuste contiene                               | Obtienes                                                                       |
| ------------------------------------------------ | ------------------------------------------------------------------------------ |
| Palabras: un mensaje, un prompt, un valor que registrar | Un cuadro que crece mientras escribes. **Intro** empieza una línea nueva. |
| Un valor corto: una URL, un ID, un asunto        | Una sola línea.                                                                |
| Código o HTML                                    | Un editor de código.                                                           |
| JSON                                             | Un editor de JSON.                                                             |
| Encendido o apagado                              | Un interruptor con su nombre al lado. Haz clic en el interruptor o en su nombre para cambiarlo. |

El diálogo se abre en lo que más probablemente has venido a buscar. Para un disparador **Webhook**, es su URL, con un botón **Copiar URL**, los métodos que acepta y una solicitud de ejemplo. Para un disparador **Manual**, es cómo se inicia el flujo de trabajo. Cualquier otro bloque se abre en sus ajustes. Un bloque sin ajustes no tiene sección **Ajustes**.

Debajo, de arriba abajo:

- **ID**, **Entradas** y **Salidas**, uno al lado del otro: el identificador del bloque, desde dónde se llega a él y qué se ejecuta después.
- **Retornos** — los datos que este bloque pasa a los pasos posteriores. Cada valor muestra la referencia exacta que lo lee, con un botón para copiarla.
- **Cómo se usa** — qué hace el bloque en una frase, los pasos para configurarlo, un ejemplo para copiar y los errores más habituales. El ejemplo se construye a partir de tu flujo de trabajo: usa el ID de este bloque, y los valores del disparador donde mete datos en un mensaje. **Más información** abre la explicación larga, y los enlaces llevan a la guía completa. Todos los bloques tienen una, y el botón **Cómo se usa** de la parte superior del diálogo salta directamente a ella.

El pie contiene:

- **Eliminar** — quita este bloque. Pregunta antes y nombra el bloque por su tipo y su identificador, como **Send Email (send-email-2)**, para que sepas cuál de varios bloques iguales se va.
- **Ejecutar solo este paso** — ejecuta solo este bloque, sin el resto del flujo de trabajo. Los valores que habría leído de otros pasos llegan vacíos, y todo lo que envíe, escriba o elimine ocurre de verdad. Se salta todas las condiciones anteriores al bloque, así que solo pueden usarlo las personas que pueden editar el flujo de trabajo.

### Usar valores de bloques anteriores

La mayoría de los ajustes pueden usar un valor de un bloque anterior o una variable: así fluyen los datos de un bloque al siguiente. Cada uno de esos ajustes tiene un botón **{ }** al final. Abre una lista de los valores que puedes usar: cada bloque anterior por su nombre, con cada valor que devuelve — cómo se llama, qué contiene y su tipo —, y después las variables de tu flujo de trabajo y las globales. Busca en ella, elige uno con el ratón o con las teclas de flecha e **Intro**, y el valor se coloca donde está el cursor.

En el ajuste, un valor se muestra como una ficha, como **Webhook › Request Body**. Pasa el cursor por encima para ver la referencia que representa, `{{local.components.webhook-1.returnValues.request-body}}`, que es lo que se guarda. El cursor salta una ficha de una vez, **Backspace** la quita entera y copiarla copia la referencia. Si conoces la sintaxis, escribe `{{` en su lugar: la misma lista se abre debajo del ajuste y se va filtrando mientras escribes.

- **Los valores que existen van primero, y el resto se muestra aparte.** Se ofrecen el disparador y los bloques que se ejecutan antes que este. Un bloque que se ejecuta antes que este solo en algunas ejecuciones —tras una salida de un **Si / Si no**, por ejemplo— lo indica, porque sus valores pueden estar vacíos aquí. Un bloque que se ejecuta después, o en una rama que no lleva hasta aquí, aparece al final, plegado y atenuado, con el motivo, y sus valores no se pueden elegir. Mientras un bloque no esté conectado, solo se muestran los valores del disparador, y la lista lo indica.
- **Un registro se abre en sus campos.** Un bloque Find One u On Create devuelve un registro completo. Elígelo para ver sus campos: primero los que el bloque transmite, que nombra su **Campos que pasar**, y después, aparte, los que no transmite, que aquí están vacíos. Un valor JSON o un conjunto de cabeceras se abre en un cuadro donde escribes una ruta, como `title` o `alerts[0].status`.
- **Cuando un bloque ya se ha ejecutado, la lista sabe qué hay dentro de sus valores.** Cada valor dice lo que contenía en la última ejecución — `"production"` o `3 fields` —, y un valor JSON o un conjunto de cabeceras se abre en los campos que tenía, cada uno con su contenido. Así, del **Cuerpo de la solicitud** de un Webhook eliges **incident.title** en lugar de escribir una ruta. La búsqueda también encuentra estos campos: escribe `title`, o `{{` y el principio de una ruta. Los campos de un registro también muestran lo que contenían. Los campos vienen de la última ejecución, así que uno que una solicitud posterior omita llega vacío en esa ejecución. Un valor que parece un secreto, como una cabecera `Authorization`, un token o una contraseña, se muestra sin su contenido.
- **Un Webhook que aún no ha recibido ninguna solicitud lo dice** en la parte superior de sus valores, con **Copiar solicitud de prueba**: un comando `curl` que envía `{"message": "Hello"}` a la URL del webhook del flujo de trabajo. Ejecútalo en un terminal mientras la lista está abierta, y los campos de la solicitud aparecen en ella en cuanto termina la ejecución que inicia, normalmente en segundos. Solo las personas que pueden ver la URL del webhook tienen el botón. Mientras el flujo de trabajo está desactivado, su URL rechaza las solicitudes, así que la lista ofrece **Probar con «Ejecutar flujo de trabajo»** en su lugar: los campos de la solicitud que envíes desde ahí aparecen de la misma forma. Un disparador Correo entrante que aún no ha recibido ningún correo lo dice en el mismo sitio; envía un correo a su dirección, y sus cabeceras y adjuntos aparecen de la misma forma.
- **Los editores de código tienen Insert value en su barra de herramientas.** En JSON, añade las comillas que necesita un valor dentro de un documento. **Ejecutar JavaScript personalizado** lee los valores a través de sus **Argumentos**, así que su código no tiene selector.
- **Los números, las contraseñas, los interruptores y las fechas mantienen su propio control,** con **{ }** al lado. Un valor elegido sustituye al control, y **abc** vuelve a la escritura.

Una ficha se vuelve ámbar cuando lo que lee no está: un bloque al que se cambió el nombre o que se eliminó, un valor que el bloque no devuelve, un bloque que se ejecuta después, un campo de un registro que su bloque no transmite o una variable que no existe. Su tooltip dice cuál es el caso. Consulta [Variables](/docs/workflows/variables) para ver la sintaxis de las referencias.

## Comprobaciones mientras construyes

El Constructor revisa todo el grafo cada vez que lo cambias e informa de lo que encuentra en una píldora de la barra de herramientas. Haz clic en la píldora para abrir **Problemas con este flujo de trabajo**, que enumera cada problema y te lleva al bloque responsable. En el lienzo, un bloque cuyos ajustes obligatorios siguen vacíos dice **Haz clic para configurar**, y un bloque con cualquier otro problema lleva una insignia en la esquina: roja para un error, ámbar para una advertencia. Pasa el cursor por la insignia para leer qué ocurre.

Detecta los errores que, si no, son invisibles hasta que una ejecución sale mal:

- un flujo de trabajo sin disparador;
- dos bloques con el mismo ID, o un ID con un punto;
- un bloque al que no llega ninguna conexión;
- un ajuste obligatorio vacío;
- JSON mal formado;
- espacios dentro de `{{ }}`;
- referencias a un paso o a un valor de retorno que no existe.

Hay algo que no puede comprobar: si existe el nombre de una variable. Los ajustes de un bloque sí pueden: una referencia a una variable que no existe aparece allí como una ficha ámbar. En cualquier otro lugar, una variable renombrada solo se nota en el registro de la ejecución.

## Tu primer flujo de trabajo

La forma más rápida de familiarizarte con el lienzo es un flujo de trabajo de dos bloques que inicias a mano:

:::steps
1. Haz clic en el bloque marcador discontinuo y, luego, en **Manual** en el panel **Añadir desencadenante**.
2. Haz clic en **Añadir componente** y, luego, en **Registro**, en **Populares**. El bloque nuevo aparece debajo del disparador. Conecta el punto **Ejecutar** del disparador con el punto de entrada del bloque Log, más abajo.
3. Haz clic en el bloque Log, que dice **Haz clic para configurar**, y escribe `Hello from ` en su **Valor**. Haz clic en **{ }** y, luego, en **JSON**, en **Manual**. El ajuste muestra **Manual › JSON** y guarda `{{local.components.manual-1.returnValues.value}}`. `manual-1` es el **Identificador** del disparador, que aparece en el bloque disparador. Haz clic en **Guardar**.
4. De vuelta en el **Constructor**, haz clic en **Ejecutar flujo de trabajo**, pon `{ "name": "Ada" }` en el campo **JSON**, haz clic en **Ejecutar flujo de trabajo manualmente** y confirma con **Ejecutar**. El flujo de trabajo sigue desactivado, y no hace falta que esté activado: una ejecución que inicias tú mismo es una **Ejecución de prueba**.
5. Se abre solo un panel **Ejecución del flujo de trabajo** que sigue la ejecución. Dice **Ejecución de prueba** en la parte superior, y el registro muestra `Value:` seguido de `Hello from` y el JSON que escribiste.
:::

Ese ciclo — añadir, conectar, configurar, ejecutar, leer el registro — es como construirás todos los flujos de trabajo.

> [!TIP]
> El JSON que escribes en **Ejecutar flujo de trabajo** llega al disparador Manual como JSON. Para leer uno de sus campos, como `name`, añade el nombre del campo a la referencia: `{{local.components.manual-1.returnValues.value.name}}`. Cuando el flujo de trabajo se ha ejecutado, el selector de valores también muestra los campos: abre **JSON** en **Manual**.

## Activarlo

Los flujos de trabajo nuevos empiezan deshabilitados, igual que cualquier flujo de trabajo que dupliques o importes. Desactivado, su disparador queda en pausa, así que nada lo inicia por sí solo, pero puedes probarlo igualmente. Mientras un flujo de trabajo está desactivado, el Constructor lo indica encima del lienzo, con un botón **Activar flujo de trabajo**.

El interruptor **Habilitado** está en la parte superior del **Constructor**, junto a **Añadir componente** y **Ejecutar flujo de trabajo**. También está en la página **Vista general** del flujo de trabajo, cuya tarjeta **Detalles del flujo de trabajo** muestra el estado actual con una píldora verde **Habilitado** o gris **Deshabilitado**: haz clic en **Editar flujo de trabajo** y abre **Más campos**. Solo las personas que pueden editar el flujo de trabajo pueden activarlo o desactivarlo; los demás ven el interruptor en gris.

Mientras un flujo de trabajo está desactivado, lo que lo inicia decide si se ejecuta:

| Iniciado por                                               | Mientras el flujo de trabajo está desactivado                                                                                                                                              |
| ---------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Su disparador: una programación, un evento de OneUptime o un correo | Se ignora.                                                                                                                                                                        |
| **Ejecutar flujo de trabajo** o **Ejecutar solo este paso** | Se ejecuta, como **Ejecución de prueba**. Sus bloques se ejecutan de verdad: un mensaje se envía de verdad y un registro se cambia de verdad. La ejecución queda marcada como **Ejecución de prueba** en las listas de ejecuciones y en la parte superior de la ejecución, con quién la inició. |
| Una llamada a su URL de webhook                            | Se rechaza con HTTP 400 y "This workflow is turned off, so its trigger can't start it. Turn it on with the Enabled switch at the top of its Builder, then try again."                                      |
| El bloque **Ejecutar otro flujo de trabajo** de otro flujo de trabajo     | Ese bloque toma su camino **Error**, y el error nombra el flujo de trabajo al que llamó. También en una ejecución de prueba: un flujo de trabajo al que llama tiene que estar activado. |

Así que el orden es: constrúyelo, pruébalo con **Ejecutar flujo de trabajo** mientras sigue desactivado, lee el registro de la ejecución y activa **Habilitado** cuando quieras que salte su disparador. Para probar un solo bloque sin ejecutarlo todo, usa **Ejecutar solo este paso** en los ajustes de ese bloque.

Para pausar un flujo de trabajo sin eliminarlo, desactiva **Habilitado**. Su disparador deja de iniciar ejecuciones. Una ejecución que está en curso termina, pero una que inició su disparador y que está aparcada en un bloque **Pausa** se cancela al despertar y se registra como un error. Una ejecución de prueba continúa.

## Ordenar el lienzo

- Arrastra los bloques para moverlos. La disposición se guarda.
- Para eliminar una línea, arrastra uno de sus extremos fuera del punto y suéltalo en una zona vacía del lienzo.
- Para eliminar un bloque, haz clic en él y usa **Eliminar** al pie de su diálogo de ajustes. Seleccionar un bloque o una línea y pulsar la tecla de retroceso también lo quita.
- No hay forma de duplicar un solo bloque. **Duplicar Flujo de trabajo** en la página **Ajustes** del flujo de trabajo copia el flujo de trabajo, con su descripción y sus etiquetas. Sus variables, **Ejecutar como**, el secreto del webhook y los propietarios se quedan en el original. El nombre de la copia viene rellenado, numerado a partir de los flujos de trabajo del proyecto ("Nightly Sync" se copia como "Nightly Sync 2"), y la copia se abre, deshabilitada.
- Apila los bloques de arriba abajo para que se lean en la dirección en la que se ejecutan: las entradas están en el borde superior y las salidas en el inferior, así que el flujo va naturalmente hacia abajo.

## Deshacer, rehacer e historial de versiones

Cada cambio que haces en el lienzo se puede revertir, aunque se haya guardado al instante.

- **Deshacer** y **Rehacer** están al principio de la barra de herramientas. Pasa el cursor por cualquiera de los dos para ver qué revertiría o volvería a hacer, y de qué bloque se trata. Cada cambio se deshace de una vez: añadir, eliminar o mover un bloque, conectar o desconectar dos bloques y guardar los ajustes de un bloque. Arrastrar un bloque cuenta como un solo cambio, por lejos que lo arrastres.
- El teclado también funciona: ⌘Z en un Mac, o Ctrl+Z, deshace, y ⇧⌘Z, Ctrl+Shift+Z o Ctrl+Y rehace. Mientras escribes en un campo o en un editor de código, las mismas teclas deshacen lo que has escrito.
- Lo que deshaces se guarda como cualquier otro cambio. Deshacer abarca lo que has hecho desde que abriste el Constructor; el historial de versiones llega más atrás.

**Historial de versiones**, en la barra de herramientas, muestra cada versión guardada del flujo de trabajo, la más reciente primero: quién la guardó, cuándo y qué cambió, como `Added "Send Email" (send-email-1)`. Los cambios que guardas con menos de 10 minutos de diferencia entre sí forman una sola versión, así que una versión es una parte del trabajo y no cada clic. Los cambios que se hacen mediante la API también son versiones, y cada cambio que hace Ask AI es una versión propia, que indica que Ask AI lo hizo por ti. Restaurar la versión anterior deshace exactamente lo que hizo Ask AI. Cuando el cambio de Ask AI se hizo sobre un cambio que aún no habías visto, el Builder los muestra como dos pasos: Deshacer revierte solo el cambio de Ask AI, y el cambio guardado antes es el paso anterior.

Para volver a una versión anterior:

:::steps
1. Haz clic en **Historial de versiones** en la barra de herramientas.
2. Haz clic en **Vista previa** en la versión. La vista previa muestra qué cambiaría al restaurarla y presenta la versión en un lienzo propio. Haz clic en un bloque de ese lienzo para leer sus ajustes.
3. Haz clic en **Restaurar esta versión**. La versión vuelve al lienzo y se guarda al instante.
:::

Restaurar es un cambio como cualquier otro. Se guarda como una versión nueva que indica qué versión restauró, así que puedes deshacerlo o restaurar la versión que tenías antes. Cualquier persona que pueda abrir el flujo de trabajo puede ver su historial; restaurar una versión requiere permiso para editar el flujo de trabajo. Se conservan las 100 versiones más recientes de cada flujo de trabajo.

## Siguientes pasos

:::cards
- [Disparadores](/docs/workflows/triggers): Las cinco formas en que puede empezar un flujo de trabajo.
- [Componentes](/docs/workflows/components): Todos los bloques que puedes añadir, con sus ajustes y salidas.
- [Variables](/docs/workflows/variables): Mueve datos entre bloques y mantén los secretos fuera de ellos.
- [Ejecuciones](/docs/workflows/runs-and-logs): Comprueba lo que hizo cada ejecución, paso a paso.
:::
