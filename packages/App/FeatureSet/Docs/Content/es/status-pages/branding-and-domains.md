# Marca y dominios de la página de estado

Tu página de estado es la pantalla de OneUptime que miran tus clientes, así que debería parecerse a ti y vivir en tu propio dominio, como `status.yourcompany.com`. Esta página recorre la página **Marca** tarjeta por tarjeta y después pone la página de estado en tu dominio: añade el dominio, añade sus registros DNS y el certificado SSL gratuito llega solo.

> [!TIP]
> ¿Eres nuevo? Sigue primero la guía: [Publicar una página de estado](/docs/guides/status-page).

:::cards
- [La página Marca](#la-página-marca): Logotipo, tema, título, favicon, enlaces, pie de página, colores e idiomas.
- [HTML, CSS y JavaScript personalizados](#html-css-y-javascript-personalizados): Todo lo que los ajustes integrados no cubren.
- [Dominios personalizados](#dominios-personalizados): Tu propio nombre de host, con un certificado gratuito.
- [La columna Estado](#leer-la-columna-estado-del-dominio): En qué punto está cada dominio de su camino a HTTPS.
:::

## Dónde está cada ajuste de marca

Abre una página de estado: la sección **Marca** de su menú lateral tiene tres entradas:

| Página | Qué defines ahí |
| ---- | ------------------ |
| **Marca** | Logotipo e imagen de portada, el tema (claro, oscuro o según el dispositivo de cada visitante), enlaces de la cabecera, el texto de introducción, la línea de copyright y los enlaces del pie de página. Plegados en **Más ajustes**: el título de la página y la descripción para buscadores, el favicon, los colores del gráfico de historial, los idiomas y la indexación en motores de búsqueda. |
| **Dominios personalizados** | Tu propio dominio, su registro DNS y su certificado SSL gratuito. |
| **HTML, CSS y JavaScript** | HTML de la cabecera, HTML del pie de página, CSS personalizado y JavaScript personalizado. |

Tres cosas que parecen de marca están en cambio en **Páginas de estado → tu página → Avanzado → Ajustes** (`{id}/settings`), porque deciden qué muestra la página y no su aspecto: el porcentaje de tiempo de actividad general, qué estados de monitor cuentan contra el tiempo de actividad y la línea «Powered by OneUptime». Las dos primeras son filas de la tarjeta **Lo que muestra tu página de estado** de esa pantalla, y la línea tiene su propia tarjeta, justo debajo, plegada en **Más ajustes**.

Antes, la marca estaba repartida en pantallas separadas: **Marca esencial**, **Cabecera**, **Pie de página**, **Página de vista general** e **Idiomas**. Sus antiguas direcciones (`{id}/header-style`, `{id}/footer-style`, `{id}/overview-page-branding` y `{id}/languages`) abren ahora la página **Marca**, así que los marcadores y enlaces antiguos siguen funcionando.

## La página Marca

**Páginas de estado → tu página → Marca → Marca** (`{id}/branding`). Cada tarjeta se guarda por separado. Tras el logotipo y el tema, las tarjetas siguen tu página de estado de arriba abajo: los enlaces de la cabecera, el texto de introducción de la parte superior de la vista general y después el pie de página. Lo que poca gente cambia está plegado en **Más ajustes**, al final: el título y la descripción para buscadores, el favicon, los colores del gráfico de historial, los idiomas y la indexación en motores de búsqueda.

### Logotipo e imagen de portada

La primera tarjeta, **Logotipo e imagen de portada**, tiene un botón **Editar imágenes** que abre dos pasos:

| Paso | Campos |
| ---- | ------ |
| **Logotipo** | La subida del logotipo (texto de ejemplo `Upload logo`), **Logotipo para el tema oscuro** (texto de ejemplo `Upload logo for the dark theme`), un logotipo opcional hecho para un fondo oscuro, y **Texto alternativo del logotipo** (texto de ejemplo `Logo of My Company`). Si dejas el texto alternativo vacío, se usa el título de la página de estado. |
| **Imagen de portada** | **Portada**, una subida (texto de ejemplo `Upload cover image`) para el banner ancho detrás de la cabecera, y **Texto alternativo de la imagen de portada**. Deja el texto alternativo vacío si la portada es puramente decorativa. |

El logotipo, el logotipo para el tema oscuro, la imagen de portada y el favicon son archivos subidos en el propio proyecto de la página de estado, y eso se comprueba cada vez que se guarda uno, desde el panel, la API, Terraform o un flujo de trabajo. Un archivo subido en otro proyecto se rechaza con las mismas palabras que un archivo que ya no existe: "The logo's file could not be found. Upload the logo again.", "The dark theme logo's file could not be found. Upload the dark theme logo again.", "The cover image's file could not be found. Upload the cover image again." o "The favicon's file could not be found. Upload the favicon again." Volver a subir la imagen desde la página lo arregla.

Tu página de estado solo muestra imágenes de su propio proyecto; una imagen que no puede mostrar se omite, como si la página no tuviera ninguna. El panel, la API y Terraform leen las imágenes de la página de la misma manera: una imagen de otro proyecto vuelve como ninguna imagen. Los correos que envía la página (a los suscriptores, y a los usuarios privados sobre su inicio de sesión) muestran su logotipo de la misma forma: un logotipo que la página no puede mostrar también se omite de ellos, en lugar de mostrarse como una imagen rota.

Esos correos llevan el logotipo dentro, así que se ve incluso donde un cliente de correo no carga imágenes de internet o no puede llegar a OneUptime: un logotipo PNG, JPEG, GIF, WebP o SVG va dentro como una imagen del tamaño de la cabecera del correo. Un logotipo SVG cuyas palabras son texto, y no formas, se muestra en cambio desde su dirección, porque el servidor no tiene ninguna fuente con la que dibujar las palabras: convierte el texto en contornos en tu herramienta de diseño, o sube un PNG.

### Tema

La tarjeta **Tema**, justo debajo del logotipo, decide cómo ven la página sus visitantes. Elige una de sus tres opciones y se guarda al instante; no hay botón **Editar**.

| Opción | Lo que ven los visitantes |
| ------ | ----------------- |
| **Claro** | La página clara, tenga como tenga configurado su dispositivo. Las páginas de estado creadas antes de que existiera el ajuste están en **Claro**, así que se ven como siempre. |
| **Oscuro** | La página oscura, tenga como tenga configurado su dispositivo. |
| **Según el dispositivo de cada visitante** | Clara u oscura, según esté configurado su dispositivo, y cambia con él mientras la página está abierta. Un botón de sol o de luna en el pie de la página permite al visitante cambiarla, y su navegador recuerda la elección. |

En la página oscura, el logotipo se coloca sobre un fondo claro, así que un logotipo pensado para una página blanca se sigue viendo bien. Una página con un **Logotipo para el tema oscuro** muestra ese en su lugar en la página oscura, tal cual, sin fondo, en su cabecera y en sus páginas de inicio de sesión. Los correos que envía la página siempre muestran el logotipo.

En la dirección de la página en OneUptime, `/status-page/:id`, una página en **Claro** u **Oscuro** también tiene el botón del sol o la luna en su pie de página, para que puedas verla en el otro tema, con su **Logotipo para el tema oscuro**, antes de elegir uno. Lo que elijas ahí dura hasta que se recarga la página y no se recuerda, así que la página siempre se abre en su propio tema, para ti y para cualquiera que abra esa dirección. En los dominios personalizados de la página, una página en **Claro** u **Oscuro** no tiene botón.

Una página de estado creada a partir de ahora empieza con **Según el dispositivo de cada visitante**. En la API y en Terraform el campo es `theme`, con uno de los valores `Light`, `Dark` o `System` (**Según el dispositivo de cada visitante**), escritos exactamente así; cualquier otro valor se rechaza. Una configuración de Terraform que no indica ningún `theme` recibe `Light`, así que una configuración escrita antes del ajuste nunca planifica un cambio en una página que gestiona.

El tema va en el HTML de la página, así que la página se dibuja con él desde el principio: una página oscura no destella en blanco mientras carga, y el navegador dibuja sus barras de desplazamiento, sus campos de formulario y, en los teléfonos, su barra de direcciones a juego. Todas las partes de la página lo siguen, incluida la página de inicio de sesión de una página de estado privada. Las barras de tiempo de actividad conservan los colores que elegiste. En la página oscura, el texto en un color de estado toma un tono más claro de ese color donde el color mismo costaría leerse, y una barra demasiado oscura para verse recibe un borde más claro.

Tu CSS y tu HTML personalizados se aplican en ambos temas; [HTML, CSS y JavaScript personalizados](#html-css-y-javascript-personalizados) explica cómo dar estilo al oscuro.

### Enlaces de la cabecera

La tabla **Enlaces de la cabecera** contiene los enlaces de la cabecera de la página de estado, como tu sitio web, tu documentación o un portal de soporte. Cada enlace tiene un **Título** y un **Enlace** (una URL, texto de ejemplo `https://link.com`), y se reordenan arrastrando. Sin enlaces, la tabla dice para qué sirven, con **Añadir Enlace de la cabecera** debajo.

To add a tab in the page itself, enter a **Title**, leave **Link** empty, and open **More fields** to enter a **Navigation Path**: `/incidents`, `/announcements`, or `/scheduled-events`. An incident path can select a category, such as `/incidents?category=security` (or `category=uncategorized`). A tab appears only while its destination is published.

The built-in tabs keep working, and selecting the built-in Incidents tab clears the category filter. External links still open in a new tab.

You can add up to three custom tabs and external links in total. Drag them to set their order, or turn on **Hidden** under **More fields** to keep a row without showing it to visitors. Check the live preview after saving.

### Texto de introducción

El **Texto de introducción** es lo primero que leen los visitantes en la vista general de la página de estado, por encima de los anuncios, el estado general y tus recursos. **Editar texto de introducción** abre un campo Markdown. Antes se llamaba **Descripción de la página de vista general**. Úsalo para una frase de contexto: qué cubre esta página y adónde acudir para obtener soporte. Una imagen que pongas en él se muestra a todos los visitantes de la página.

### Tres descripciones, tres lectores

Una página de estado tiene tres descripciones, cada una con el nombre de quien la lee:

| Campo | Dónde se configura | Quién lo lee |
| --- | --- | --- |
| **Descripción interna** | La tarjeta **Detalles de la página de estado** en la **Vista general** de la página | Solo tu equipo. Los visitantes nunca la ven. |
| **Descripción para buscadores** | **Título y descripción para buscadores**, en **Más ajustes** de **Marca** | Los buscadores y las vistas previas de enlaces. |
| **Texto de introducción** | **Texto de introducción** en **Marca** | Los visitantes, en la parte superior de la página de estado. |

Para cambiar lo que leen los visitantes en la página, edita el **Texto de introducción**.

### Pie de página

- **Información de copyright**: **Editar copyright** abre un campo, **Información de copyright**, con el texto de ejemplo `Acme, Inc.`.
- **Enlaces del pie de página**: el mismo par **Título** y **Enlace** que los enlaces de la cabecera, ordenados arrastrando y añadidos con **Añadir Enlace del pie de página**.

Los enlaces de la cabecera son para navegar; los del pie de página, para la letra pequeña, como el aviso legal, la privacidad y los términos.

### Más ajustes

La última sección de la página está plegada en **Más ajustes**, porque poca gente cambia lo que contiene. Plegada, su cabecera nombra sus cuatro primeras secciones (**Título y descripción para buscadores**, **Favicon**, **Color de barra predeterminado** y **Reglas de color de las barras**), después cuántas más hay (**Idiomas** e **Indexación en motores de búsqueda**), y muestra cada una que difiere de lo que trae una página de estado nueva: un título de página o una descripción para buscadores, un favicon, un color de barra predeterminado distinto del verde con el que empieza toda página, reglas de color de barra distintas de las recomendadas, un idioma predeterminado distinto del inglés, una lista de idiomas más corta o la indexación desactivada. Haz clic en ella para abrirla: es una sola tarjeta, con sus secciones una debajo de otra, cada una con su título, separadas por divisores.

**Título y descripción para buscadores, y favicon.** Se configuran una vez, si acaso, y ninguno de los dos es lo que leen los visitantes en la página, que es el **Texto de introducción**.

- **Título y descripción para buscadores**: el nombre de la página en la pestaña del navegador y en los correos a suscriptores, y la descripción que muestran los buscadores. **Editar** abre **Título de la página** (texto de ejemplo `e.g., Acme Status`) y **Descripción para buscadores**. Los buscadores y las vistas previas de enlaces los muestran, así que escríbelos para un cliente, no para tu equipo.
- **Favicon**: **Editar favicon** abre la subida de **Favicon**: el pequeño icono de la pestaña del navegador.

**Colores del gráfico de historial.** Aparte del **Tema**, son los únicos ajustes de color integrados de una página de estado. Cada barra del historial de tiempo de actividad es un día.

- **Color de barra predeterminado**: **Editar color de barra predeterminado** abre el selector **Color de barra predeterminado**. Es el color de un día con el que no coincide ninguna regla de color de las barras. Toda página de estado nueva empieza con verde.
- **Reglas de color de las barras**: una tabla ordenada de reglas que ordenas arrastrando. Cada regla tiene **Cuando el % de tiempo de actividad es mayor o igual que** y **Entonces, usa este color de barra**; las columnas de la tabla dicen `When Uptime Percent >=` y `Then, Bar Color is`. Las reglas se comprueban desde arriba, y la primera que alcanza el tiempo de actividad de un día fija su color, así que mantén los porcentajes altos por encima de los bajos: una regla debajo de otra con el mismo porcentaje o uno menor nunca colorea un día. El color de una regla nueva ya viene elegido, uno que las demás reglas aún no usan; elige en su lugar el que quieras.
- **Vista previa de los colores de las barras**: cada color que puede tomar un día, como lo ve la mayoría de las personas (**Visión de color completa**) y como lo ven las personas con daltonismo rojo-verde (**Deuteranopía (rojo-verde)**, **Protanopía (rojo-verde)**). Avisa cuando dos colores se ven iguales para ellas y cuando una regla nunca colorea un día.

Un día del que la página no tiene datos siempre se dibuja gris con rayas diagonales, digan lo que digan las reglas. Sin reglas, un día toma el color del estado de monitor más grave que tuvo, por breve que fuera: dos minutos en Offline pintan todo el día del color de Offline. Por eso una página de estado creada en el panel empieza con las reglas recomendadas, que colorean un día según cuánto tiempo estuvo caído:

| Cuando el % de tiempo de actividad es al menos | Color de barra | En un día completo |
| ------------------------- | --------- | ------------- |
| 100 | `#22c55e` verde | Sin caídas |
| 99 | `#fde047` amarillo pálido | Hasta 14 minutos 24 segundos caído |
| 95 | `#c2410c` naranja oscuro | Hasta 72 minutos caído |
| 0 | `#7f1d1d` rojo muy oscuro | Más de 72 minutos caído |

El tiempo de actividad de un día se mide sobre la parte del día que tiene datos, contando los estados elegidos en **Cuenta como tiempo de inactividad**. Los colores recomendados difieren en luminosidad además de en tono, así que las personas con daltonismo rojo-verde, aproximadamente uno de cada doce hombres, pueden distinguirlos; el verde de Operational y el rojo de Offline con los que empiezan los estados de monitor les parecen casi iguales. Una página creada antes de estas reglas, o mediante la API o Terraform, no tiene reglas hasta que añadas alguna: una tabla **Reglas de color de las barras** vacía y **Vista previa de los colores de las barras** ofrecen ambas **Usar reglas recomendadas**. Mediante la API, envía `"miscDataProps": {"addRecommendedBarColorRules": true}` con la solicitud que crea la página de estado.

Cuántos días abarca el gráfico no se define aquí. Eso es **Historial de tiempo de actividad**, en la tarjeta **Lo que muestra tu página de estado** de **Avanzado → Ajustes**, de 1 a 90 días. Qué estados de monitor cuentan como caída es **Cuenta como tiempo de inactividad**, en la misma fila de esa tarjeta.

**Idiomas.** La sección **Idiomas** define el selector de idioma que los visitantes tienen en el pie de página. **Editar idiomas** abre dos campos:

| Campo | Qué hace |
| ----- | ------------ |
| **Idioma predeterminado** | El idioma que ven los visitantes nuevos, elegido de una lista que nombra cada idioma en su propia lengua y en inglés (`Deutsch (German)`). Su valor predeterminado es el inglés, y los visitantes siempre pueden cambiarlo desde el pie de página. Los suscriptores también reciben sus mensajes en él, salvo que leyeran la página en otro idioma al suscribirse. |
| **Idiomas habilitados** | Una selección múltiple, texto de ejemplo `All languages`. Déjala vacía y se ofrecen todos los idiomas admitidos; elige algunos y el pie de página solo lista esos. |

OneUptime incluye dieciocho idiomas: inglés, alemán, francés, español, italiano, portugués, neerlandés, danés, noruego, sueco, ruso, japonés, coreano, chino (simplificado), chino (tradicional), hindi, persa y árabe. El persa y el árabe se leen de derecha a izquierda, así que una página mostrada en uno de ellos se dispone desde la derecha, desde el primer momento si ese idioma es su idioma predeterminado. Sus barras de tiempo de actividad siguen empezando a la izquierda por el día más antiguo.

**Indexación en motores de búsqueda.** Un interruptor, **Permitir que los motores de búsqueda indexen esta página de estado**, decide si Google, Bing y otros buscadores pueden incluir la página. Está activado de forma predeterminada. No hay botón **Editar**: el interruptor se guarda en cuanto lo cambias. Desactívalo y la página se sirve con `noindex, nofollow` (una etiqueta meta robots y una cabecera `X-Robots-Tag`); cualquiera que tenga el enlace puede seguir abriéndola. Los buscadores pueden tardar unas semanas en retirar una página que ya habían indexado. El interruptor solo afecta a la página en sus dominios personalizados. Su URL de vista previa se sirve siempre con `noindex, nofollow`, así que una página de estado solo aparece en los resultados de búsqueda cuando tiene un dominio personalizado.

> [!TIP]
> Desactiva **Permitir que los motores de búsqueda indexen esta página de estado** mientras una página sea solo interna o aún se esté configurando, para que una página a medio hacer no empiece a posicionarse con el nombre de tu marca.

## Porcentaje de tiempo de actividad y estados de inactividad

Ambos están en la fila **Historial de tiempo de actividad** de la tarjeta **Lo que muestra tu página de estado**, en **Páginas de estado → tu página → Avanzado → Ajustes** (`{id}/settings`). No hay botón **Editar**: cada uno se guarda en cuanto lo cambias.

- **Mostrar porcentaje de tiempo de actividad general**: un interruptor, desactivado de forma predeterminada. Mientras está activado, **Precisión** a su lado elige cuántos decimales muestra el porcentaje: `99%`, `99.9%`, `99.99%` (el predeterminado) o `99.999%`. En OneUptime Cloud, activar el porcentaje requiere el plan **Scale**; su precisión puede cambiarse en todos los planes.
- **Cuenta como tiempo de inactividad**: los estados de monitor, como etiquetas de colores, cuyo tiempo cuenta contra el tiempo de actividad en esta página. Aquí decides, por ejemplo, si un estado degradado cuenta contra el tiempo de actividad. Siempre queda al menos un estado elegido.

Antes eran dos tarjetas propias, **Porcentaje de tiempo de actividad general** y **Estados de monitor de tiempo de inactividad**, cada una tras un botón **Editar**. Consulta [Visión general de las páginas de estado](/docs/status-pages/index#elegir-qué-se-muestra-en-la-página) para el resto de la tarjeta.

## HTML, CSS y JavaScript personalizados

**Páginas de estado → tu página → Marca → HTML, CSS y JavaScript** (`{id}/custom-code`) tiene cuatro tarjetas, cada una editada por separado y guardada en una columna de la página de estado:

| Tarjeta | Columna | Qué contiene |
| ---- | ------ | ------------- |
| **HTML de la cabecera** | `headerHTML` | HTML que se muestra en lugar de la cabecera de la página, con su logotipo y sus enlaces (texto de ejemplo `Insert Custom HTML here.`). |
| **HTML del pie de página** | `footerHTML` | HTML que se muestra en lugar del pie de la página, con sus enlaces y sus selectores de idioma y tema. |
| **CSS personalizado** | `customCSS` | Estilos para toda la página (texto de ejemplo `Insert Custom CSS here.`). |
| **JavaScript personalizado** | `customJavaScript` | Un script que ejecuta la página (texto de ejemplo `Insert Custom JavaScript here.`). |

> [!IMPORTANT]
> El HTML, el CSS y el JavaScript personalizados solo se sirven en un dominio personalizado verificado. Están desactivados en la dirección predeterminada `/status-page/:id`, porque esa dirección comparte el origen con sesión iniciada de OneUptime.

En OneUptime Cloud, añadir o cambiar cualquiera de ellos requiere el plan **Growth**. Vaciarlos funciona en todos los planes, así que el código personalizado que añadió una prueba siempre se puede quitar.

**No hay selector de color de marca.** Aparte del **Tema**, que hace la página clara u oscura, los únicos ajustes de color integrados en cualquier parte son **Color de barra predeterminado** y las reglas de color de las barras del gráfico de historial, en **Más ajustes** de la página **Marca**. Las fuentes, los colores de fondo, los colores de acento y los retoques de diseño pasan todos por **CSS personalizado**. Si buscabas un campo de «color de marca», esta es la respuesta: no existe, y este cuadro es la forma de hacerlo.

**Código personalizado en el tema oscuro.** Tu CSS y tu HTML personalizados se aplican en ambos temas. Mientras la página está oscura, su elemento `<html>` tiene la clase `dark`, así que una regla CSS que empieza por `html.dark` da estilo solo al tema oscuro: `html.dark .my-banner { background: #1e293b; }`. Una regla sin ella se aplica en ambos, así que un color de fondo o de texto que pongas para la página clara se mantiene también en la oscura: revisa tu CSS personalizado en ambos temas. Si la página tiene CSS personalizado o HTML personalizado en la cabecera o en el pie, la tarjeta **Tema** lo indica bajo sus opciones.

> [!WARNING]
> El JavaScript personalizado se ejecuta en los navegadores de tus visitantes, en una página que se abre precisamente cuando alguien cree que algo está roto. Mantenlo pequeño, aloja tú mismo lo que cargue siempre que puedas y pruébalo antes de confiar en él.

## Dominios personalizados

De forma predeterminada, una página de estado está disponible en la URL de vista previa de su pantalla **Vista general**. Para ponerla en tu propio nombre de host, ve a **Páginas de estado → tu página → Marca → Dominios personalizados** (`{id}/domains`).

La tarjeta **Dominios personalizados** dice qué hacer: apunta el registro CNAME de cada dominio al registro CNAME de páginas de estado de tu instalación, y OneUptime emite el certificado SSL del dominio y lo renueva por ti. Si no hay nada configurado, la tabla dice **Todavía no hay dominios personalizados**, con **Añadir dominio personalizado** debajo. La tabla tiene dos columnas, **Dominio** y **Estado**, y filtros para **Dominio**, **CNAME válido** y **SSL aprovisionado**.

Poner la página en tu dominio lleva tres pasos, todos en esta página, y solo los dos primeros son tuyos:

1. **Añadir el dominio**: escribe la dirección que la gente abrirá, como `status.yourcompany.com`.
2. **Añadir sus registros DNS** en tu proveedor de DNS. El cuadro de diálogo **Configuración de DNS** los muestra: un registro CNAME para la dirección y, la primera vez que el proyecto usa un dominio, un registro TXT que demuestra que el dominio es del proyecto.
3. **El certificado SSL gratuito se emite automáticamente** en cuanto se encuentran los registros. No hay ningún botón que pulsar.

```mermaid title="De un dominio personalizado nuevo a HTTPS"
flowchart TB
    A["Escribir la dirección"] --> B["Configuración de DNS muestra los registros"]
    B --> C["Añadirlos en tu proveedor de DNS"]
    C --> D{"¿Registros encontrados?"}
    D -->|"Todavía no"| E["Comprobar ahora dice lo que encontró"]
    E --> D
    D -->|"Sí"| F["Dominio verificado"]
    F --> G["Certificado gratuito pedido a Let's Encrypt"]
    G --> H["Servido por HTTPS, normalmente en menos de 15 minutos"]
```

### Antes de empezar

- **Tu instalación necesita un registro CNAME de páginas de estado.** OneUptime Cloud tiene uno. En una instalación autoalojada, apúntalo a un nombre de host que apunte a tu servidor de OneUptime (un registro A), y asegúrate de que el servidor responde en los puertos 80 y 443: por ahí llegan los visitantes y Let's Encrypt a cada dominio personalizado. Sin él, la tarjeta y el cuadro de diálogo **Configuración de DNS** dicen «Custom Domains not enabled for this OneUptime installation» en lugar de mostrar un registro.
- **Primero se comprueba un servidor autoalojado.** **Añadir dominio personalizado** y **Configuración de DNS** dicen qué le falta todavía al servidor para que cualquier dominio personalizado pueda funcionar, bajo «This server is not ready for custom domains yet»: si el ajuste del registro CNAME está configurado, si su nombre de host se resuelve, si llega a este OneUptime por el puerto 80 y acepta conexiones en el puerto 443, y si el servidor emite certificados gratuitos. Cada línea dice qué cambiar y dónde. Las comprobaciones se ejecutan desde el propio servidor, así que las personas de fuera de tu red deben llegar al nombre de host por los mismos puertos.

:::tabs
@tab Docker Compose
```ini title="config.env"
STATUS_PAGE_CNAME_RECORD=oneuptime.yourcompany.com
```
@tab Kubernetes
```yaml title="values.yaml"
statusPage:
  cnameRecord: oneuptime.yourcompany.com
```
:::

### Añadir el dominio

:::steps
#### Abrir Añadir dominio personalizado

En **Dominios personalizados**, haz clic en **Añadir dominio personalizado**. El cuadro de diálogo pide una sola cosa.

#### Escribir la dirección

En **Dominio** (texto de ejemplo `status.example.com`), escribe la dirección completa que la gente abrirá, como `status.yourcompany.com`. Un enlace pegado también funciona: solo se conserva su nombre de host. Para usar la raíz de un dominio, escribe el propio dominio.

#### Mantener el certificado gratuito o subir el tuyo

**Más campos** está plegado, y su cabecera dice qué certificado usará el dominio: «Emitimos un certificado SSL gratuito para este dominio y lo renovamos automáticamente.» Ábrelo solo para usar un certificado propio: activa **Subir certificado personalizado** y pega el **Certificado** y la **Clave privada del certificado** en formato PEM. Ambos pasan entonces a ser obligatorios. La clave se guarda cifrada y no se vuelve a mostrar. Un certificado y una clave que no se corresponden se rechazan, con el motivo bajo el campo que falla. Lo mismo ocurre con un certificado caducado o que aún no es válido, y con uno cuyos nombres no cubren el dominio: un certificado comodín cubre los nombres un nivel por debajo del suyo.

#### Continuar

Haz clic en **Continuar**. Si el proyecto ha verificado el dominio en el que está la dirección, el dominio se añade y se abre su **Configuración de DNS**, con el registro CNAME que hay que añadir. Si no, OneUptime añade ese dominio a **Ajustes del proyecto → Avanzado → Dominios**, y se abre la **Configuración de DNS** con los dos registros, para que verifiques el dominio ahí mismo, sin salir de la página.
:::

El nombre completo de un dominio queda fijado al añadirlo, así que **Editar** solo cambia su certificado. En un dominio que sirve tu propio certificado, **Clave privada del certificado** aparece vacía en el diálogo **Editar**: déjala en blanco para conservar la clave guardada, que es todo lo que necesita un certificado renovado con la misma clave, o pega una clave nueva. En un dominio con el certificado gratuito, activar **Subir certificado personalizado** pide la clave. Para usar otra dirección, añádela y elimina la antigua. Se rechaza un nombre que ya use un panel o un formulario, en cualquier proyecto: un dominio muestra una sola página de estado, un solo panel o un solo formulario.

Añadir un dominio al proyecto requiere permiso para crear dominios del proyecto (**Create Domain**, o Propietario del proyecto o Administrador del proyecto), y verificarlo requiere **Edit Domain**. Sin ellos, el cuadro de diálogo dice quién puede hacerlo.

### Configuración de DNS y verificación

El cuadro de diálogo **Configuración de DNS** muestra cada registro que aún falta en tu proveedor de DNS, un campo por fila, cada uno con un botón de copiar:

| Registro | **Tipo** | **Nombre** | **Valor** |
| ------ | -------- | -------- | --------- |
| Demuestra que el dominio es del proyecto, hasta que se verifica | `TXT` | El dominio, por ejemplo `yourcompany.com` | Su texto de verificación, `oneuptime-verification-…` |
| Apunta la dirección a OneUptime | `CNAME` | La dirección completa, por ejemplo `status.yourcompany.com` | El registro CNAME de páginas de estado de tu instalación |

El registro TXT se añade una vez por dominio: cada dirección posterior en él solo necesita su registro CNAME. Para una dirección bajo el dominio, los dos están en nombres distintos, porque un nombre con un registro CNAME no puede tener ningún otro registro; para la raíz del dominio, el registro ALIAS o de aplanamiento de CNAME está junto al registro TXT.

> [!NOTE]
> Para un dominio raíz, sin subdominio, el cuadro de diálogo añade una nota: muchos proveedores de DNS no permiten ahí un registro CNAME. Usa en su lugar el registro ALIAS, ANAME o de aplanamiento de CNAME de tu proveedor, con el mismo valor.

Haz clic en **Comprobar ahora** para buscar los registros al momento. Comprueba primero el registro TXT y, en cuanto lo encuentra, añade el dominio a la página de estado y comprueba su registro CNAME. Cada registro muestra entonces su propio estado, **Encontrado**, **Valor incorrecto**, **Aún no encontrado** o **No se pudo comprobar**, y debajo lo que OneUptime buscó y lo que obtuvo, con lo que hay que cambiar:

- «Buscamos el registro CNAME de status.yourcompany.com y no obtuvimos nada.» El registro aún no está, o aún no es visible: un registro nuevo puede tardar un rato en aparecer.
- «Buscamos el registro CNAME de status.yourcompany.com y obtuvimos other.example.net, pero esperábamos oneuptime.yourcompany.com.» El registro apunta a otro sitio: cambia su valor.
- «Buscamos el registro CNAME de status.yourcompany.com y no obtuvimos nada, pero el nombre responde con la dirección 203.0.113.10.» El nombre tiene un registro A, o su proveedor de DNS lo pasa por un proxy o lo aplana (la nube naranja de Cloudflare lo hace), lo que oculta el registro CNAME a todo el mundo: sustituye el registro A, o pon el nombre en DNS only.

OneUptime sigue toda la cadena de CNAME, así que cuenta un registro que apunta a un nombre tuyo, que a su vez apunta al registro de tu instalación. También cuenta un nombre cuyas solicitudes llegan a OneUptime, aunque su proveedor de DNS oculte el registro CNAME.

En cuanto se encuentra el registro CNAME, el cuadro de diálogo dice «Tu registro CNAME está verificado.» y qué pasa después con el certificado. El certificado gratuito se pide en ese momento. Si las solicitudes a la dirección siguen sin llegar a OneUptime, por ejemplo porque un proxy delante de un servidor autoalojado no transmite la dirección, el cuadro de diálogo lo indica: el certificado no se puede emitir hasta que lleguen.

OneUptime comprueba el registro CNAME de cada dominio sin verificar y verifica el tuyo en cuanto está activo, vuelvas o no: cada 15 minutos durante la primera hora después de añadir el dominio, cada hora durante el primer día, a diario durante los primeros 30 días y cada semana a partir de entonces. Si editas el dominio, o si **Comprobar ahora** no encuentra ningún registro, esto vuelve a empezar. Hasta que un dominio esté verificado y su certificado esté listo, su fila tiene una acción **Configuración de DNS** que abre el mismo cuadro de diálogo. En un dominio verificado cuyo pedido de certificado falla una y otra vez, o cuyo certificado ha caducado, **Comprobar ahora** vuelve a pedirlo ahí y muestra por qué falló el último pedido. Pide como mucho una vez por dominio cada 15 minutos; entretanto, OneUptime sigue intentándolo por su cuenta.

### Certificados SSL

Cada dominio personalizado recibe un certificado gratuito de Let's Encrypt, emitido y renovado automáticamente. No hay nada que pulsar:

- **Comprobar ahora** pide el certificado en cuanto se encuentra el registro. El cuadro de diálogo dice entonces que el certificado suele estar activo en menos de 15 minutos.
- Cuando una comprobación programada verifica un dominio, pide el certificado del dominio en esa misma comprobación.
- La renovación es automática, mucho antes de que caduque el certificado. Si tu DNS no responde un momento mientras se renueva un certificado, el certificado se sigue sirviendo y se renueva en un intento posterior. Una comprobación de DNS fallida nunca retira un certificado que aún es válido.

Un certificado nuevo se sirve en menos de 15 minutos desde su emisión, porque esa es la frecuencia con la que los certificados se escriben en los servidores que responden por tu dominio. La columna Estado dice _normalmente_ en menos de 15 minutos: cuando muchos dominios esperan a la vez, se procesan de pocos en pocos.

Cada certificado de OneUptime se pide desde una cuenta compartida de Let's Encrypt, y Let's Encrypt limita cuántos pedidos nuevos puede hacer una cuenta en poco tiempo y cuántas veces puede fallar un pedido para el mismo dominio. OneUptime mantiene todos sus pedidos (dominios nuevos, **Comprobar ahora**, reemisiones y renovaciones) dentro de esos límites en conjunto, y las renovaciones siempre van primero, así que una avalancha de dominios nuevos nunca retrasa las renovaciones que mantienen en línea los dominios existentes.

Si un pedido falla, la columna Estado lo dice, con el motivo en la línea de debajo, y **Comprobar ahora** en **Configuración de DNS** también lo muestra. OneUptime sigue intentándolo por su cuenta, esperando un poco más tras cada fallo consecutivo, de modo que un dominio cuyo pedido falla una y otra vez no agote los pedidos que necesitan todos los demás dominios. Las causas habituales son un registro CAA en tu dominio que no permite `letsencrypt.org` y, en una instalación autoalojada, un servidor al que Let's Encrypt no puede llegar por el puerto 80; en una instalación autoalojada, los registros del worker tienen los detalles. Cuando hayas corregido la causa, haz clic en **Comprobar ahora** para volver a pedirlo al momento. Hace como mucho un pedido por dominio cada 15 minutos; un clic entretanto muestra cómo fue el último pedido.

Si subiste tu propio certificado en **Más campos**, OneUptime sirve ese en su lugar, en menos de 15 minutos desde que lo guardas. Sube su sustituto antes de que caduque editando el dominio.

Cuando un dominio está a punto de dejar de abrirse por HTTPS por una causa que solo tu proyecto puede arreglar, los Propietarios del proyecto reciben un correo que nombra el dominio, el motivo, la fecha en que deja de funcionar y su página **Dominios personalizados**, y la Salud de la configuración del proyecto lo indica arriba. Es el caso de un certificado gratuito que lleva un día sin poder renovarse y al que le quedan menos de tres semanas, de un registro CNAME que ya no apunta a OneUptime mientras el certificado todavía funciona, o de un certificado que subiste y que caduca en los próximos 30 días, y de nuevo en los próximos 7. Cada caso se avisa una vez, en un correo al día como máximo. Un servidor autoalojado no envía ese correo con `CUSTOM_DOMAIN_CERTIFICATE_EMAILS=false` (`letsEncrypt.customDomainCertificateEmails: false` en el chart de Helm).

Una instalación autoalojada emite certificados gratuitos cuando tiene una clave de cuenta de Let's Encrypt. Con `PROVISION_SSL=true` (`ssl.provision` en el chart de Helm), OneUptime crea una y la conserva. Detrás de un proxy propio, `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt` (`letsEncrypt.enabled: true` en el chart de Helm) hace lo mismo: los dominios personalizados deben entonces llegar al propio servidor en los puertos 80 y 443. `LETS_ENCRYPT_ACCOUNT_KEY` (`letsEncrypt.accountKey` en el chart de Helm) define en su lugar una clave propia. Sin ninguno de ellos, no emite certificados gratuitos. En ese caso, un dominio está activo en cuanto se verifica su registro CNAME, y su columna Estado lo dice: sirve su HTTPS desde tu propio proxy o balanceador de carga, o sube un certificado en **Más campos**.

### Volver a emitir un certificado

La renovación automática cubre el caso normal, pero a veces quieres un certificado completamente nuevo ahora mismo: una clave privada que prefieres no conservar, un certificado que no le gusta a tu propio escáner o un dominio que cambió aguas arriba. En cuanto se ha pedido un certificado gratuito para un dominio, su fila muestra una acción **Volver a emitir SSL**.

Su cuadro de diálogo, **Volver a emitir el certificado SSL de esta página de estado**, pide a Let's Encrypt un certificado nuevo para el dominio y sustituye con él el que se está sirviendo. Tu página de estado sigue en línea con el certificado existente mientras tanto, y el nuevo se sirve en menos de 15 minutos. Haz clic en **Volver a emitir el certificado SSL** para pedirlo.

> [!NOTE]
> Un dominio solo se puede volver a emitir una vez cada 24 horas. Let's Encrypt limita la frecuencia con la que puede emitirse el mismo dominio, y cada certificado de OneUptime se pide desde una cuenta compartida, incluidas las renovaciones automáticas que mantienen en línea las páginas de todos los demás. Dentro de ese plazo, el cuadro de diálogo te dice cuánto falta en lugar de hacer el pedido. Si en ese momento se está pidiendo un certificado para el dominio, o los pedidos de Let's Encrypt de la instalación se han agotado por ahora, el cuadro de diálogo lo dice, no se pide nada y la pulsación no cuenta como tu reemisión.

La acción no aparece en un dominio que usa un certificado que subiste tú: no hay certificado de Let's Encrypt que volver a emitir, así que sube uno nuevo editando el dominio. Tampoco aparece antes de que se pida el primer certificado del dominio, cosa que ocurre sola en cuanto se verifica su registro CNAME.

El mismo botón, con el mismo límite de 24 horas, está en los dominios personalizados de los paneles, en **Paneles → tu panel → Enlace público → Dominios personalizados**, que funcionan igual que los dominios personalizados de las páginas de estado: consulta [Compartir y paneles públicos](/docs/dashboards/sharing#dominios-personalizados).

### Leer la columna Estado del dominio

La columna **Estado** indica en qué punto está cada dominio en su camino hacia HTTPS, en uno de diez estados. Cuando un pedido ha fallado, el motivo aparece en la línea de debajo.

| Lo que dice la columna Estado | Qué significa |
| --------------------------- | ------------- |
| Esperando al DNS: añade el registro CNAME. | El registro CNAME aún no se encuentra. Abre **Configuración de DNS** para ver el registro, añádelo en tu proveedor de DNS y después haz clic en **Comprobar ahora** o espera a la próxima comprobación programada. |
| Emitiendo un certificado gratuito, normalmente en menos de 15 minutos. | El registro está verificado y el certificado se está pidiendo o escribiendo. No hay nada que hacer. |
| Todavía no se ha podido emitir un certificado gratuito. Lo seguimos intentando. | El registro está verificado, pero el pedido de su certificado falló, por el motivo de la línea de debajo. Corrige la causa, abre **Configuración de DNS** y haz clic en **Comprobar ahora** para volver a pedirlo al momento. |
| Certificado caducado. Seguimos intentando renovarlo. | El certificado del dominio ha caducado porque sus renovaciones fallaron. Abre **Configuración de DNS** y haz clic en **Comprobar ahora** para renovarlo al momento y ver por qué. |
| Certificado emitido, se renueva automáticamente. | Listo. El dominio sirve su certificado por HTTPS, y OneUptime lo renueva. |
| Certificado emitido, pero su renovación ha fallado. Lo seguimos intentando. | El dominio sigue sirviendo un certificado válido, pero su última renovación falló, por el motivo de la línea de debajo. OneUptime lo vuelve a intentar mucho antes de que caduque el certificado. |
| Usa tu certificado subido. | El registro está verificado y el dominio se sirve con el certificado que subiste. |
| El certificado subido caduca pronto. Sube uno renovado. | El certificado que subiste caduca en los próximos 30 días, en la fecha de la línea de debajo. Edita el dominio y pega su certificado renovado antes de esa fecha. La Salud de la configuración del proyecto también lo indica. |
| El certificado subido caducó. Sube uno renovado. | El certificado que subiste caducó en la fecha de la línea de debajo, así que los navegadores rechazan el dominio. Edita el dominio y pega su certificado renovado. |
| Verificado. Usa el HTTPS de tu propio proxy. | En una instalación autoalojada sin clave de cuenta de Let's Encrypt, el registro está verificado y el dominio está activo. Su HTTPS corre a cargo de tu propio proxy, salvo que subas un certificado. |

:::details Un dominio sigue en «Esperando al DNS» mucho después de añadir el registro
Abre **Configuración de DNS** y haz clic en **Comprobar ahora**: debajo del registro, dice lo que OneUptime buscó y lo que obtuvo. Comprueba que el nombre del registro sea el dominio completo, como `status.yourcompany.com`, y que su valor coincida con el registro CNAME de tu instalación. Si dice que el nombre responde con una dirección, el nombre tiene un registro A o su proveedor de DNS lo pasa por un proxy: sustituye el registro A, o pon el nombre en DNS only. En un dominio raíz, usa un registro ALIAS, ANAME o CNAME aplanado.
:::

:::details La columna Estado dice que no se pudo emitir un certificado gratuito
La columna Estado da el propio motivo de Let's Encrypt y qué hacer al respecto: a menudo, un registro CAA en tu dominio que deja fuera `letsencrypt.org` o, en una instalación autoalojada, un servidor que no responde en el puerto 80. Corrige la causa y haz clic en **Comprobar ahora** en **Configuración de DNS** para volver a pedirlo.
:::

### Quién puede comprobar y volver a emitir

**Comprobar ahora**, pedir el certificado de un dominio y **Volver a emitir SSL** cambian el dominio, así que necesitan permiso para editarlo: **Edit Status Page Domain**, o un rol que lo incluya (Propietario del proyecto, Administrador del proyecto, Miembro del proyecto, Administrador de páginas de estado o Miembro de páginas de estado).

Alguien que solo puede leer el dominio, como un Visor o un Visor de páginas de estado, sigue viendo la columna **Estado** y el registro que hay que añadir en **Configuración de DNS**. Para esa persona, **Comprobar ahora** y **Volver a emitir SSL** están bloqueados y dicen qué permiso necesita. OneUptime sigue comprobando cada dominio y pidiendo su certificado por su cuenta de todos modos.

Lo mismo vale para las claves de API. Una clave que solo puede leer los dominios de páginas de estado no puede llamar a `verify-cname`, `check-dns`, `order-ssl` ni `reissue-ssl` en `/status-page-domain`. Dale **Read Status Page Domain** y **Edit Status Page Domain** si lo necesita. Cuando no se encuentra el registro, `verify-cname` se niega indicando lo que buscó y lo que obtuvo, con las mismas palabras que muestra **Configuración de DNS**; `check-dns` responde en cualquier caso por cada registro que buscó.

## Powered by OneUptime

La línea «Powered by OneUptime» no es un ajuste de marca. Tiene su propia tarjeta, **Powered by OneUptime**, plegada en **Más ajustes** debajo de la tarjeta **Lo que muestra tu página de estado**, en **Páginas de estado → tu página → Avanzado → Ajustes** (`{id}/settings`): **Mostrar la marca Powered By OneUptime**, activado de forma predeterminada. Desactívalo para ocultar la línea; se guarda al momento. En OneUptime Cloud, ocultarla requiere el plan **Scale**. En instalaciones autoalojadas, ocultarla forma parte de la Enterprise Edition: en la Community Edition, todas las páginas de estado muestran la línea.

## Próximos pasos

:::cards
- [Visión general de las páginas de estado](/docs/status-pages/index): Qué muestra la página y quién puede verla.
- [Recursos y grupos de la página de estado](/docs/status-pages/resources-and-groups): Elige lo que los visitantes ven realmente en la página.
- [Suscriptores y anuncios](/docs/status-pages/subscribers): Los correos que llevan tu logotipo y enlazan a tu dominio.
- [API pública](/docs/status-pages/public-api): Lee la página como JSON, también en tu propio dominio.
:::
