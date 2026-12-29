# Compartir y seguridad

Un formulario está abierto a cualquiera que tenga su enlace, y cada envío puede avisar a tu equipo de guardia o poner una ventana de mantenimiento en tu calendario. Esta página trata de la página **Compartir** del formulario — el enlace, desactivar el formulario, el mensaje después de enviar y la lista de IP permitidas — y de cada otra comprobación que pasa una solicitud por el camino. También explica cómo servir el formulario en tu propio dominio.

:::cards
- [Compartir el enlace](#compartir-el-enlace): Cópialo, ábrelo y restablécelo cuando llegue demasiado lejos.
- [Un enlace para cada plantilla](#un-enlace-para-cada-plantilla): Un marcador por caso, un solo formulario detrás de todos.
- [Solo quienes inician sesión](#solo-quienes-inician-sesión): Invita a las personas que pueden abrir el formulario, o deja que tu inicio de sesión único les inicie la sesión.
- [Dominios personalizados](#dominios-personalizados): Sirve el formulario en tu propio dominio, con un certificado gratuito.
- [Qué protege un formulario](#qué-protege-un-formulario): Cada comprobación que pasa una solicitud, en orden.
- [Solución de problemas](#solución-de-problemas): Qué significa cada mensaje de la página del formulario, y qué hacer.
:::

## La página Compartir

| Tarjeta | Lo que contiene |
| --- | --- |
| **Estado** | **Acepta envíos** — si el enlace del formulario funciona. |
| **Enlace para compartir** | Cada dirección en la que responde el formulario, cada una con **Copiar enlace**, y **Restablecer enlace**. |
| **Quién puede abrir este formulario** | **Solo quienes inician sesión** — si solo las personas que eliges pueden abrir el formulario, una vez que inician sesión. |
| **Después de enviar** | El **Mensaje de agradecimiento** que ven las personas cuando envían, bajo el número de lo que creó el formulario. |
| **Más ajustes** | La **Lista de IP permitidas**, plegada hasta que la abras. |

## Compartir el enlace

La tarjeta **Enlace para compartir** enumera cada dirección en la que responde el formulario: primero sus [dominios personalizados](#dominios-personalizados), luego su enlace en OneUptime, como `https://oneuptime.com/accounts/form/<share-key>`:

- Cada dirección abre el formulario en una pestaña nueva, tal como lo ve la gente, y **Copiar enlace** a su lado la copia.
- Un dominio personalizado que aún no funciona se marca como **Aún no activo**, con el motivo. Sin dominio personalizado, una línea bajo el enlace ofrece **Añadir un dominio personalizado**.
- **Restablecer enlace** da al formulario un enlace nuevo, después de que lo confirmes. El enlace anterior deja de funcionar al momento y muestra el mensaje de no disponible, así que todas las personas con las que lo compartiste necesitan el nuevo. Úsalo cuando un enlace ha llegado más lejos de lo que debía. Los dominios personalizados del formulario no llevan clave, y siguen funcionando.

Cualquiera que tenga el enlace puede abrir el formulario y enviarlo, sin una cuenta de OneUptime y sin iniciar sesión. Tener la sesión iniciada no cambia nada: OneUptime solo sabe quién envió por el nombre y el correo escritos en el formulario. Así que trata el enlace como un número de teléfono de tu equipo de guardia. Compártelo donde lo encontrarán las personas que deben usarlo — una página de la intranet, un runbook de soporte, un mensaje fijado en un chat — y no en un sitio web público, salvo que quieras envíos de cualquiera.

Para que solo las personas que eliges abran y envíen el formulario, activa **Solo quienes inician sesión** — consulta [Solo quienes inician sesión](#solo-quienes-inician-sesión).

El enlace lleva una clave aleatoria propia, no el ID del formulario. En una instalación autoalojada se sirve desde tu propio host de OneUptime, y solo funciona en la dirección que configuran `HTTP_PROTOCOL` y `HOST`: si se abre con otro nombre del servidor, o con su dirección IP, las solicitudes del formulario se rechazan como si vinieran de otro sitio web.

Los enlaces a los antiguos formularios de incidente, `/accounts/incident-form/<share-key>`, abren el mismo formulario en su nueva dirección.

### Un enlace para cada plantilla

Cada una de las [plantillas](/docs/forms/building#plantillas) del formulario tiene un enlace propio: el enlace del formulario con `?template=` y el id de la plantilla, como `https://oneuptime.com/accounts/form/<share-key>?template=<template-id>`. **Copiar enlace** en la página **Plantillas** del formulario lo copia. Abre el formulario con esa plantilla rellenada, así que un equipo puede guardar un marcador por caso mientras tú mantienes un solo formulario. Cuando el remitente elige otra plantilla, la dirección de su navegador la sigue, así que el enlace que copia es el formulario tal como lo ve. En un [dominio personalizado](#dominios-personalizados), el enlace de una plantilla es el dominio con el mismo `?template=`, como `https://report.acme.com/?template=<template-id>`, y **Restablecer enlace** lo deja funcionando.

El enlace de una plantilla es el enlace del formulario: funciona mientras el formulario está en **Acepta envíos**, y **Restablecer enlace** lo retira junto con el resto. Un enlace que nombra una plantilla que eliminaste abre el formulario como si no nombrara ninguna — con la plantilla predeterminada, si la hay.

### Desactivar un formulario

Para dejar de aceptar envíos sin eliminar el formulario, desactiva **Acepta envíos**. El enlace muestra entonces "Este formulario no está disponible. Es posible que se haya desactivado o que el enlace esté desactualizado.", y la tarjeta **Enlace para compartir** te recuerda que el formulario está desactivado. Vuelve a activarlo y el mismo enlace funciona de nuevo. Los dominios personalizados del formulario muestran el mismo mensaje mientras está desactivado. Las solicitudes que ya recibió siguen abiertas para [las personas que las siguen](/docs/forms/follow-ups).

### El mensaje de agradecimiento

Después de un envío, la página dice "Gracias: tu respuesta se ha enviado." y da el número de lo que se creó, y luego tu **Mensaje de agradecimiento**, en Markdown. Úsalo para decir qué pasa a continuación, y adónde acudir cuando algo es urgente. Sin él, la página muestra solo el mensaje estándar.

Una imagen en la descripción o el mensaje de agradecimiento del formulario se muestra a todos los que abren el enlace mientras el formulario está en **Acepta envíos**. Desactiva el formulario, o quita la imagen, y la imagen vuelve a ser privada, salvo que algo más que ve todo el mundo la siga conteniendo.

## Solo quienes inician sesión

Activa **Solo quienes inician sesión**, en **Quién puede abrir este formulario** de la página **Compartir** del formulario, para que solo las personas que eliges abran y envíen el formulario. Al activarlo se te pide que confirmes. Desde entonces, cada visitante encuentra primero una página de inicio de sesión, en el enlace del formulario y en cada dominio personalizado. Muestra el nombre del formulario y nada más: ni sus preguntas, ni sus plantillas, ni su logotipo, ni quién puede iniciar sesión. Una vez iniciada la sesión, el formulario indica quién la inició, con **Cerrar sesión** al lado.

Abre **Usuarios privados** en el menú lateral del formulario para añadir por correo electrónico a las personas que pueden iniciar sesión. Cada una recibe por correo una invitación cuyo enlace le permite elegir una contraseña. El enlace funciona durante 24 horas, y **¿Olvidaste tu contraseña?** en la página de inicio de sesión envía uno nuevo. La tabla muestra quién está **Registrado**, qué invitación está en **Invitación enviada** y el **Último inicio de sesión** de cada uno. Quitar a alguien, o una contraseña nueva, cierra su sesión en todas partes en su siguiente solicitud.

Abre **Inicio de sesión único** para que tu proveedor de identidad inicie la sesión de las personas, con SAML u OpenID Connect. Cada proveedor muestra los valores que debes pegar en tu proveedor de identidad. Quien tu proveedor de identidad deje entrar se convierte en usuario privado la primera vez que inicia sesión. Desactivar un proveedor, o eliminarlo, cierra la sesión de todos los que inició. **Requerir SSO para iniciar sesión** desactiva el inicio de sesión con contraseña: entonces todos inician sesión con inicio de sesión único, y a quien haya iniciado sesión con contraseña se le cierra en su siguiente solicitud.

Una sesión dura hasta que pasa 30 días sin usarse. Sus cookies solo se envían con las solicitudes propias del formulario, así que ningún otro sitio puede abrir o enviar el formulario con ellas ni cerrar la sesión de nadie. Los intentos de inicio de sesión están limitados para cada dirección y cada cuenta, y las páginas de inicio de sesión y de contraseña olvidada responden igual tanto si una dirección puede iniciar sesión como si no.

Un envío nombra solo el nombre y el correo escritos en el formulario, como en cualquier otro formulario, no el usuario privado que lo hizo. Una imagen de la descripción o del mensaje de agradecimiento del formulario sigue siendo pública en su dirección imposible de adivinar mientras el formulario acepta envíos, como en una página de estado que pide a sus visitantes iniciar sesión: así la cargan los navegadores de los usuarios privados.

En OneUptime Cloud, el inicio de sesión único y **Requerir SSO para iniciar sesión** requieren el plan **Scale**. En la API, los usuarios privados y los proveedores de inicio de sesión único son registros propios: `/form-private-user`, `/form-sso` y `/form-oidc`, cada uno con permisos que llevan su nombre.

## Dominios personalizados

De entrada, un formulario se sirve en su enlace, en la dirección propia de OneUptime. Para servirlo en un dominio tuyo, como `report.acme.com`, abre la página **Dominios personalizados** del formulario, justo después de **Compartir** en su menú lateral. Funciona como los [dominios personalizados de una página de estado](/docs/status-pages/branding-and-domains#dominios-personalizados).

Poner el formulario en tu propio dominio lleva tres pasos, y solo los dos primeros son tuyos:

1. **Añadir el dominio**: escribe la dirección que la gente abrirá, como `report.acme.com`.
2. **Añadir sus registros DNS** en tu proveedor de DNS. El cuadro de diálogo **Configuración de DNS** los muestra: un registro CNAME para la dirección y, la primera vez que el proyecto usa un dominio, un registro TXT que demuestra que el dominio es del proyecto.
3. **El certificado SSL gratuito se emite automáticamente** en cuanto se encuentra el registro. No hay ningún botón que pulsar.

Cuando el dominio funciona, la tarjeta **Enlace para compartir** lo muestra encima del enlace del formulario. Los dos abren el mismo formulario.

### Añadir un dominio

Haz clic en **Añadir dominio personalizado**. El cuadro de diálogo pide una sola cosa:

- **Dominio**: la dirección completa que la gente abrirá, con el texto de ejemplo `report.example.com`. Un enlace pegado también funciona: solo se conserva su nombre de host. Para usar la raíz de un dominio, escribe el propio dominio.
- **Más campos**: plegado. Ábrelo solo para usar un certificado propio: activa **Subir certificado personalizado** y pega el **Certificado** y su **Clave privada del certificado**. La clave se guarda cifrada y no se vuelve a mostrar. Un certificado y una clave que no se corresponden se rechazan, con el motivo bajo el campo que falla. También se rechaza un certificado que ha caducado o que aún no es válido, y uno cuyos nombres no cubren el dominio: un certificado comodín cubre los nombres de un nivel por debajo del suyo.

Haz clic en **Continuar**. Si el proyecto ha verificado el dominio en el que está la dirección, en **Ajustes del proyecto** > **Avanzado** > **Dominios**, el dominio se añade y se abre su **Configuración de DNS**. Si no, OneUptime añade ese dominio al proyecto y la **Configuración de DNS** se abre también con su registro TXT, para que lo verifiques ahí mismo. El nombre de un dominio y su formulario quedan fijos en cuanto se añade, así que **Editar** solo cambia su certificado: para cambiar cualquiera de los dos, añade el nuevo dominio y elimina el antiguo. En un dominio que sirve tu propio certificado, **Clave privada del certificado** aparece vacía en el diálogo **Editar**: déjala en blanco para conservar la clave guardada, que es todo lo que necesita un certificado renovado con la misma clave, o pega una clave nueva. En un dominio con el certificado gratuito, activar **Subir certificado personalizado** pide la clave.

Un dominio muestra una sola página de estado, un solo panel o un solo formulario, así que se rechaza un nombre que ya tenga cualquiera de ellos, en cualquier proyecto: "report.acme.com is already in use: a domain can show only one status page, dashboard or form. Choose another subdomain, or remove report.acme.com where it is used first."

### Configuración de DNS y Comprobar ahora

El cuadro de diálogo **Configuración de DNS** muestra cada registro que debes añadir en tu proveedor de DNS, cada campo con un botón para copiarlo: **Tipo** `CNAME`, **Nombre** el dominio completo que añadiste, y **Valor** el registro CNAME de tu instalación, después del registro TXT del dominio mientras el proyecto no lo haya verificado. Debajo de cada registro, **Comprobar ahora** dice lo que OneUptime buscó y lo que obtuvo. Para un dominio raíz, muchos proveedores de DNS no permiten un registro CNAME: usa en su lugar el registro ALIAS, ANAME o CNAME aplanado de tu proveedor, con el mismo valor.

OneUptime comprueba cada dominio sin verificar, y cuando encuentra el registro pide el certificado gratuito de Let's Encrypt del dominio en esa misma comprobación. Comprueba cada 15 minutos durante la primera hora después de añadir el dominio, cada hora durante el primer día, a diario durante los primeros 30 días y cada semana a partir de entonces. Si editas el dominio, o si **Comprobar ahora** no encuentra ningún registro, esto vuelve a empezar. Para comprobarlo al momento, haz clic en **Comprobar ahora**. Mientras un dominio no funciona, su fila tiene una acción **Configuración de DNS** que abre el mismo cuadro de diálogo, donde **Comprobar ahora** también vuelve a pedir un certificado que falló o caducó, como mucho una vez por dominio cada 15 minutos. La renovación es automática, mucho antes de que caduque el certificado.

La columna **Estado** dice en qué punto está cada dominio en su camino hacia HTTPS, con los mismos diez estados que los dominios de una página de estado: consulta [Leer la columna Estado del dominio](/docs/status-pages/branding-and-domains#leer-la-columna-estado-del-dominio). Cuando un pedido falló, el motivo está en la línea de debajo: normalmente un registro CAA de tu dominio que no permite `letsencrypt.org` o, en una instalación autoalojada, un servidor al que Let's Encrypt no llega por el puerto 80. Antes de que un dominio deje de abrirse por HTTPS por una causa que solo tu proyecto puede arreglar, los Propietarios del proyecto reciben un correo sobre ello, como ocurre con los dominios de una página de estado.

Cuando ya se ha pedido un certificado gratuito para un dominio, su fila muestra **Volver a emitir SSL**, que pide a Let's Encrypt un certificado totalmente nuevo antes de la renovación automática, una vez cada 24 horas por dominio. Mientras tanto, el formulario sigue en línea con el certificado actual. Un certificado que subiste lo renuevas tú: edita el dominio y pega el nuevo.

### Qué muestra el dominio

Un dominio muestra su formulario en su raíz, como `https://report.acme.com`, y nada más de OneUptime: ninguna página de inicio de sesión ni ningún otro formulario. Cualquier otra dirección del dominio abre el formulario en su raíz, conservando su consulta, así que el enlace de una plantilla también funciona allí. La página es la del formulario: su logotipo o ninguno, nunca el de OneUptime, su nombre como título de la pestaña, con el tema claro y sin las analíticas de OneUptime. El captcha, los archivos y el mensaje de agradecimiento funcionan allí como en el enlace, y se aplica cada comprobación de [Qué protege un formulario](#qué-protege-un-formulario), con el dominio como la página propia del formulario.

- **Restablecer enlace** solo cambia el enlace del formulario en OneUptime: sus dominios no llevan clave, así que siguen funcionando.
- Desactivar **Acepta envíos** cierra el formulario también en sus dominios, con el mensaje de no disponible.
- Eliminar el formulario elimina sus dominios, y **Duplicar formulario** no copia ninguno. Un dominio eliminado deja de mostrar el formulario al momento.

### En una instalación autoalojada

Los formularios usan el registro CNAME de las páginas de estado: `STATUS_PAGE_CNAME_RECORD` en `config.env`, o `statusPage.cnameRecord` en el chart de Helm. Para dar a los dominios de formularios un destino propio, define `FORM_CNAME_RECORD`: en `config.env` para Docker Compose, o con el `extraEnv` de todo el chart en Helm. Sin ninguno de los dos, la página **Dominios personalizados** dice que los dominios personalizados no están habilitados en lugar de mostrar un registro, y OneUptime no verifica dominios de formularios ni pide certificados para ellos.

El servidor debe responder en el puerto 80, donde Let's Encrypt comprueba cada dominio. Los certificados gratuitos se activan con `PROVISION_SSL=true` (`ssl.provision` en el chart de Helm), o detrás de un proxy propio con `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt` (`letsEncrypt.enabled: true`): OneUptime crea su clave de cuenta de Let's Encrypt y la conserva, salvo que definas una propia en `LETS_ENCRYPT_ACCOUNT_KEY` (`letsEncrypt.accountKey` en el chart de Helm). Una instalación sin nada de esto no pide certificados: el dominio de un formulario funciona en cuanto se verifica su registro, servido con el HTTPS de tu propio proxy o con un certificado que subas. Con el captcha activado, una clave de sitio que enumere los nombres de host en los que funciona debe enumerar también los dominios del formulario.

### Quién puede gestionar los dominios

Los Propietarios del proyecto y Administradores del proyecto, y cualquiera con **Edit Form**, pueden añadir los dominios de un formulario, comprobarlos, volver a emitir sus certificados y eliminarlos. También pueden hacerlo los permisos solo para los dominios de un formulario, como **Edit Form Domain**: la [Visión general de los formularios](/docs/forms/index#permisos) los enumera. Cualquiera que pueda leer un formulario ve sus dominios, su **Estado** y el registro en **Configuración de DNS**; para esas personas, **Comprobar ahora** y **Volver a emitir SSL** están bloqueados y dicen qué permiso necesitan. Una clave de API funciona igual en `/form-domain`: `verify-cname`, `order-ssl` y `reissue-ssl` necesitan **Edit Form Domain** o **Edit Form**.

## Qué protege un formulario

```mermaid title="Abrir un formulario y enviarlo"
sequenceDiagram
    participant V as Navegador de la<br/>persona visitante
    participant O as OneUptime
    V->>O: Abrir el formulario,<br/>desde su propia página
    O-->>V: Preguntas, plantillas y marca
    V->>O: Enviar las respuestas
    O->>O: Cada comprobación<br/>de abajo, en orden
    O-->>V: El número de lo que se creó
```

Cada solicitud pasa estas comprobaciones, en este orden:

1. La solicitud debe venir de la propia página del formulario, no de otro sitio web — consulta [Solicitudes desde otros sitios web](#solicitudes-desde-otros-sitios-web).
2. Debe estar dentro de los límites de frecuencia.
3. El formulario debe existir, estar en **Acepta envíos** y pertenecer a un proyecto con un plan que incluya formularios.
4. Debe venir de una dirección de la **Lista de IP permitidas**, cuando el formulario tiene una.
5. Debe venir de uno de los usuarios privados del formulario, con la sesión iniciada, cuando el formulario está configurado como **Solo quienes inician sesión** — consulta [Solo quienes inician sesión](#solo-quienes-inician-sesión).
6. Un envío debe superar el captcha, cuando la instancia tiene el captcha activado.
7. Cada respuesta debe estar dentro de los límites de tamaño y encajar con su pregunta — consulta [Crear un formulario](/docs/forms/building#límites-de-tamaño).
8. Lo que forman las respuestas y los ajustes debe poder crearse: un incidente o una alerta necesita una gravedad, un evento un fin posterior a su inicio.
9. Un envío debe caber en la cuota por hora del formulario — consulta [Límites de frecuencia](#límites-de-frecuencia).
10. Sus archivos deben caber en la cuota por hora de archivos del formulario, justo antes de guardarse.

El logotipo y el favicon de un formulario forman parte del formulario: se envían dentro de la respuesta que lo abre, en base64, solo una vez superadas las cinco primeras comprobaciones, y nunca desde una dirección propia. Nadie puede obtenerlos sin el formulario, y ningún archivo puede obtenerse por su id a través de un formulario; los propios archivos siguen siendo privados. Un formulario muestra solo imágenes subidas en su propio proyecto: un archivo de otro proyecto se rechaza al guardar el formulario, y nunca se envía a su página.

### Lista de IP permitidas

Para limitar un formulario a tus propias redes:

:::steps
1. Abre la página **Compartir** del formulario.
2. Abre **Más ajustes** y haz clic en **Editar lista de IP permitidas**.
3. Escribe una red por línea y guarda. La tarjeta las lista entonces bajo **Lista de IP permitidas**.
:::

Cada línea es una de estas:

| Entrada | Ejemplo | Nota |
| --- | --- | --- |
| Una dirección IPv4 | `203.0.113.7` | |
| Una dirección IPv6 | `2001:db8::7` | Coincide se escriba como se escriba, en mayúsculas o con sus ceros escritos. |
| Un rango IPv4 o IPv6, en notación CIDR | `10.0.0.0/8`, `2001:db8::/32` | Los rangos `/0` se rechazan — deja la lista vacía para permitir todas las redes. |

Una dirección IPv4 debe escribirse como tal: escrita al modo IPv6, como `::ffff:203.0.113.7`, se rechaza. La lista se comprueba cada vez que se guarda — desde el panel, la API, Terraform o un flujo de trabajo —, y una línea que nunca podría coincidir se rechaza con un mensaje que la nombra. Deja la lista vacía para permitir todas las redes. En cuanto tiene una entrada, se rechaza una solicitud cuya dirección no puede determinarse.

En OneUptime Cloud, fijar la lista de IP permitidas requiere el plan **Scale** — tanto al crear un formulario con una a través de la API como al editarlo —, igual que la lista de IP permitidas de un [panel público](/docs/dashboards/sharing). Vaciarla funciona en todos los planes. En instalaciones autoalojadas, cambiarla forma parte de la Enterprise Edition: en la Community Edition, una lista ya configurada sigue aplicándose y solo se puede quitar.

### Solicitudes desde otros sitios web

Un navegador le dice a un servidor qué página envió una solicitud. Cuando la página de otro sitio web hace que el navegador de un visitante abra o envíe un formulario, la solicitud se rechaza con "This form can only be used from its own page." — antes de que ningún límite de frecuencia la cuente, y sea cual sea el enlace, así que la respuesta no dice nada sobre qué formularios existen.

Una solicitud se rechaza cuando su cabecera `Sec-Fetch-Site` está presente y dice algo distinto de `same-origin` o `none`, o cuando su cabecera `Origin` está presente y no es tu dirección de OneUptime — `HTTP_PROTOCOL` y `HOST`, con el puerto cuando `HOST` tiene uno. Un envío también debe mandarse como JSON (`application/json`); uno mandado como campos de formulario de una página web, o como texto sin formato, se rechaza con "The request must be a JSON object holding the form's answers in "data".". Leer un formulario también requiere la cabecera que la página del formulario añade a cada solicitud que hace, `X-OneUptime-Form: 1`: una página no puede hacer que un navegador añada una cabecera sin un script, y el script de otro sitio web que añade una se delata con su `Origin`.

### Límites de frecuencia

Abrir un formulario y enviarlo están limitados por dirección de red, y enviar está limitado también por formulario:

- **Abrir un formulario** — por formulario desde una dirección, y por dirección en todos los formularios, con margen para que toda una oficina abra el enlace a la vez. Superado cualquiera de los dos, la página muestra "Demasiadas solicitudes. Vuelve a intentarlo más tarde." Si no se puede contactar con el limitador de frecuencia, los formularios se siguen abriendo.
- **Enviar, por dirección** — por formulario desde una dirección, y por dirección en todos los formularios. Superado cualquiera de los dos, el remitente ve "Se han enviado demasiados informes desde tu red. Espera unos minutos y vuelve a intentarlo." Todos los que están detrás de una misma dirección — una red de oficina, una puerta de enlace VPN — comparten estos límites, y cada envío cuenta, incluso uno que luego se rechaza por una respuesta incorrecta.
- **Enviar, por formulario** — cuántos registros puede crear un formulario en una hora, desde todas las direcciones juntas, así que incluso los envíos desde muchas direcciones a la vez solo pueden avisarte un número limitado de veces por hora. Solo cuenta un envío que superó todas las demás comprobaciones, justo antes de crearse su registro. Superado, todos ven "Este formulario está recibiendo demasiados envíos en este momento. Vuelve a intentarlo más tarde." hasta que termina la ventana. **Restablecer enlace** empieza el enlace nuevo con una cuota nueva.
- **Archivos, por formulario** — cuántos megabytes de archivos puede recibir un formulario en una hora, desde todas las direcciones juntas. Solo cuentan los archivos de un envío que pasó todas las demás comprobaciones, justo antes de guardarse. Pasado ese límite, un envío con archivos se rechaza con "Este formulario está recibiendo demasiados archivos en este momento. Vuelve a intentarlo más tarde." hasta que termina la ventana; uno sin archivos sigue pasando.

Cada límite responde `429` con una cabecera `Retry-After`, en segundos, y la página le dice al remitente cuándo volver a intentarlo. Las ventanas son fijas, no móviles. Cada límite por dirección cuenta además juntas las direcciones de un mismo /64 de IPv6, con diez veces su número. Si no se puede contactar con el limitador de frecuencia, los envíos se rechazan en lugar de dejarlos pasar sin contar: la API responde `503`, y el remitente ve "No se pueden aceptar envíos en este momento. Vuelve a intentarlo en unos minutos."

En una instalación autoalojada, estas variables de entorno de la app de OneUptime cambian los límites:

| Variable | Valor predeterminado | Lo que fija |
| --- | --- | --- |
| `FORM_RATE_LIMIT_WINDOW_SECONDS` | `60` | La ventana para abrir formularios, en segundos. |
| `FORM_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW` | `120` | Cuántas veces puede una dirección abrir un formulario por ventana. |
| `FORM_RATE_LIMIT_PER_IP_PER_WINDOW` | `600` | Cuántas veces puede una dirección abrir formularios por ventana, en todos los formularios. |
| `FORM_SUBMIT_RATE_LIMIT_WINDOW_SECONDS` | `900` | La ventana de los límites de envío por dirección, en segundos. |
| `FORM_SUBMIT_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW` | `10` | Envíos a un formulario desde una dirección por ventana. |
| `FORM_SUBMIT_RATE_LIMIT_PER_IP_PER_WINDOW` | `30` | Envíos desde una dirección por ventana, en todos los formularios. |
| `FORM_SUBMIT_RATE_LIMIT_PER_FORM_WINDOW_SECONDS` | `3600` | La ventana del límite por formulario, en segundos. |
| `FORM_SUBMIT_RATE_LIMIT_PER_FORM_PER_WINDOW` | `60` | Registros que puede crear un formulario por ventana, desde todas las direcciones juntas. |
| `FORM_SUBMIT_FILE_RATE_LIMIT_WINDOW_SECONDS` | `3600` | La ventana del límite de archivos por formulario, en segundos. |
| `FORM_SUBMIT_FILE_RATE_LIMIT_MEGABYTES_PER_FORM_PER_WINDOW` | `200` | Megabytes de archivos que un formulario puede recibir por ventana, desde todas las direcciones juntas. |

Cada variable también lee su nombre antiguo, con `INCIDENT_FORM_` delante en lugar de `FORM_` — como `INCIDENT_FORM_SUBMIT_RATE_LIMIT_PER_FORM_PER_WINDOW` —, así que una instalación que ajustó los formularios de incidente conserva sus límites; el nombre nuevo gana cuando ambos están fijados. En Docker Compose, defínelas en `config.env` y vuelve a ejecutar `npm start`. Los valores del chart de Helm no las transmiten: añádelas tú mismo al entorno del contenedor `app`, con `app.extraEnv` o el `extraEnv` de todo el chart. `TRUSTED_PROXY_HOPS` decide qué dirección cuentan los límites por dirección.

### Captcha

Cuando tu instancia de OneUptime tiene hCaptcha activado, el formulario muestra un captcha, y un envío que no lo ha superado se rechaza. No hay un ajuste por formulario. Una instalación autoalojada activa el captcha con `CAPTCHA_ENABLED`, `CAPTCHA_SITE_KEY` y `CAPTCHA_SECRET_KEY` — los mismos ajustes que protegen el registro. Sin él, los límites de frecuencia y la lista de IP permitidas soportan la carga.

### Análisis de malware

Una instalación autoalojada puede hacer que ClamAV analice en busca de malware cada archivo que envían las personas antes de guardarlo: los archivos de un formulario y los que las personas suben con la sesión iniciada o con una clave de API. Configura `CLAMAV_HOST` (y `CLAMAV_PORT`, `3310` de forma predeterminada) con un daemon de ClamAV. Con Docker Compose, `COMPOSE_PROFILES=clamav` y `CLAMAV_HOST=clamav` en `config.env` inician el ClamAV incluido con OneUptime; con Helm, activa `clamav.enabled`. Un archivo que ClamAV marca se rechaza, indicando cuál, y no se guarda nada del envío. Mientras ClamAV no responde, todos los archivos se rechazan con "Ahora mismo no se pueden analizar los archivos en busca de virus, así que no se aceptaron. Vuelve a intentarlo en unos minutos." (503), así que ningún archivo se guarda sin revisar. Sin `CLAMAV_HOST`, los archivos no se analizan, como hasta ahora.

El ClamAV incluido con OneUptime descarga sus firmas de `database.clamav.net` al arrancar y las mantiene al día: una conexión hacia fuera de tu red. En una red sin acceso a internet, define `clamav.privateMirror` (`CLAMAV_PRIVATE_MIRROR` en Docker Compose) para obtenerlas de un espejo interno de firmas CVD (con `ssl.trustedCaBundle` o `TRUSTED_CA_CERTIFICATES_FILE` para espejos HTTPS con una CA interna), define `clamav.disableFreshclam: true` (`CLAMAV_DISABLE_FRESHCLAM=true`) con firmas cargadas de antemano en `clamav.existingSignaturesPvc`, o apunta `CLAMAV_HOST` (`clamav.host` en el chart de Helm) a un daemon de ClamAV propio: consulta [Instalación aislada (air-gapped)](/docs/installation/air-gapped#lo-que-aún-sale-de-la-red).

## Solución de problemas

:::details El enlace dice que el formulario no está disponible
"Este formulario no está disponible. Es posible que se haya desactivado o que el enlace esté desactualizado." La página da la misma respuesta sea cual sea el motivo, así que nunca le dice a un desconocido si un formulario existe:

- **Acepta envíos** está desactivado en la página **Compartir**.
- El enlace se sustituyó con **Restablecer enlace**. Comparte el nuevo.
- El formulario se eliminó.
- En OneUptime Cloud, el proyecto está por debajo del plan **Growth**, o su suscripción está impagada.
- El enlace se cortó al copiarlo.
:::

:::details El dominio del formulario no muestra el formulario
Abre la página **Dominios personalizados** del formulario y lee la columna **Estado** del dominio: hasta que su registro esté verificado y su certificado esté listo, un navegador muestra una advertencia de certificado, o nada en absoluto. Un dominio que ya no está en la página, porque se eliminó él o su formulario, muestra una página de no encontrado, y uno cuyo dominio principal ya no está verificado muestra el mensaje de no disponible. En una instalación autoalojada, comprueba que el registro apunte a tu servidor de OneUptime y que el servidor responda en los puertos 80 y 443.
:::

:::details El formulario solo puede abrirse desde una red permitida
"Este formulario solo se puede abrir desde una red permitida." La dirección del remitente no está en la **Lista de IP permitidas** del formulario: añade su red, o vacía la lista. En una instalación autoalojada detrás de un proxy o un balanceador de carga, comprueba `TRUSTED_PROXY_HOPS` — cuando es demasiado bajo, OneUptime ve la dirección de tu proxy en lugar de la del remitente. La página dice lo mismo cuando el formulario se abrió en otra dirección distinta de la de tu propio OneUptime: abre el enlace exactamente como lo muestra la tarjeta **Enlace para compartir**.
:::

:::details Demasiados envíos
"Se han enviado demasiados informes desde tu red. Espera unos minutos y vuelve a intentarlo." Todos los que están detrás de una misma dirección comparten los límites por dirección, lo que importa durante una caída grande, cuando mucha gente lo notifica a la vez. La página dice cuándo volver a intentarlo. "Este formulario está recibiendo demasiados envíos en este momento. Vuelve a intentarlo más tarde." es en cambio la cuota por formulario: no tiene que ver con la red del remitente, y los avisos se vuelven a aceptar cuando termina la ventana. Si los envíos no son genuinos porque el enlace llegó más lejos de lo que debía, **Restablecer enlace** detiene el enlace anterior al momento.
:::

:::details Los envíos no pueden aceptarse ahora mismo
"No se pueden aceptar envíos en este momento. Vuelve a intentarlo en unos minutos." No se pudo contactar con el limitador de frecuencia, así que los envíos se rechazan en lugar de dejarlos pasar sin contar. Abrir el formulario sigue funcionando. En una instalación autoalojada, comprueba que Valkey, la caché en la que cuenta el limitador de frecuencia, está activo y accesible desde la app de OneUptime.
:::

:::details Este formulario no puede crear un incidente porque no tiene gravedad
El formulario no pide una gravedad, sus ajustes no nombran ninguna — o la que nombraban se eliminó — y su plantilla de incidente tampoco fija ninguna. Elige una gravedad en la página **Al enviar** del formulario. Consulta [Sin gravedad no hay incidente](/docs/forms/on-submit#cómo-un-envío-se-convierte-en-un-incidente).
:::

:::details Este formulario no puede crear una alerta porque no tiene gravedad
El formulario de alertas no pide una gravedad, y sus ajustes no nombran ninguna — o la que nombraban se eliminó. Elige una gravedad en la página **Al enviar** del formulario. Consulta [Cómo un envío se convierte en una alerta](/docs/forms/on-submit#cómo-un-envío-se-convierte-en-una-alerta).
:::

:::details Se rechaza un envío
El mensaje dice qué está mal: falta una respuesta obligatoria o solo tiene espacios, una respuesta es demasiado larga o no encaja con su pregunta, la dirección de correo no es una sola dirección normal, o una ventana de mantenimiento termina antes de empezar. "La verificación del captcha ha fallado. Vuelve a intentarlo." significa que no se superó el captcha, o que caducó: resuélvelo de nuevo. En una instalación autoalojada en la que todos los envíos fallan el captcha, comprueba que `CAPTCHA_SITE_KEY` y `CAPTCHA_SECRET_KEY` están ambos fijados.
:::

:::details Una pregunta no está en el formulario
El editor marca las preguntas que deja fuera del formulario público — un campo personalizado que se eliminó, por ejemplo —, y **Vista previa** dice cuándo omite una. Consulta [Cuando el editor marca una pregunta](/docs/forms/building#cuando-el-editor-marca-una-pregunta). Una pregunta con la insignia **Oculto** se deja fuera a propósito: solo las plantillas la responden. Consulta [Preguntas ocultas](/docs/forms/building#preguntas-ocultas). Una pregunta también puede estar en el formulario para una plantilla y fuera de él para otra: cada plantilla puede ocultar una pregunta, o hacer una que el formulario oculta. Abre **Editar** de la plantilla y revisa sus **Preguntas**. Consulta [Cómo pregunta una plantilla cada pregunta](/docs/forms/building#cómo-pregunta-una-plantilla-cada-pregunta).
:::

:::details Una plantilla no rellena una pregunta
La respuesta de una plantilla solo se usa mientras sigue encajando con su pregunta: una opción que la pregunta aún ofrece, un registro que el formulario aún ofrece, un texto que no es demasiado largo. Edita la plantilla, responde de nuevo a la pregunta y guárdala. Consulta [Plantillas](/docs/forms/building#plantillas).
:::

:::details El incidente o el evento no está en la página de estado
Es así a propósito: los incidentes de un formulario se declaran ocultos, y los eventos de mantenimiento siguen ocultos salvo que los ajustes de **Publicación** del formulario digan otra cosa. Consulta [Lo que crea un envío](/docs/forms/on-submit).
:::

:::details No se avisó a nadie
El incidente de un formulario ejecuta las políticas de guardia que nombran sus ajustes, o las de su plantilla cuando estos no nombran ninguna, y lo que añadan tus reglas de guardia, como cualquier otro incidente; la alerta de un formulario, las políticas que nombran sus ajustes y lo que añadan tus reglas de guardia de alertas. Sin ninguna de ellas, no se avisa a nadie. Una alerta que empieza en un estado posterior, como **Reconocido**, no avisa a nadie, a propósito. Añade una política de guardia en la página **Al enviar** del formulario, o escribe una regla de guardia que coincida con sus incidentes o sus alertas — por una etiqueta que el formulario siempre añade, por ejemplo.
:::

## Próximos pasos

:::cards
- [Visión general de los formularios](/docs/forms/index): Para qué sirven los formularios, los permisos y la API.
- [Crear un formulario](/docs/forms/building): Las preguntas, las preguntas ocultas y las plantillas.
- [Lo que crea un envío](/docs/forms/on-submit): El incidente o el evento que crea cada envío.
- [Seguimiento de un envío](/docs/forms/follow-ups): Quienes envían siguen su solicitud, escriben a tu equipo y añaden a otras personas.
:::
