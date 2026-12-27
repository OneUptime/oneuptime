# Política de llamadas entrantes

Una política de llamadas entrantes da a tu equipo un número de teléfono que contacta con quien esté de guardia. Cuando alguien llama, OneUptime hace sonar, una tras otra, a las personas de las reglas de escalado de la política hasta que alguien contesta, y pasa la llamada. Los números y las llamadas funcionan con tu propia cuenta de Twilio.

```mermaid title="De una llamada telefónica a la persona de guardia"
flowchart TB
    caller["Quien llama marca el número de la política"] --> twilio["Twilio recibe la llamada"]
    twilio --> greeting["OneUptime reproduce el saludo"]
    greeting --> ring["Hacer sonar a la persona de la siguiente regla"]
    ring --> answered{"¿Contesta<br/>a tiempo?"}
    answered -->|"Sí"| connected["Se pasa la llamada"]
    answered -->|"No"| more{"¿Otra regla?"}
    more -->|"Sí"| ring
    more -->|"No"| repeat{"¿Repetir la política?"}
    repeat -->|"Sí"| ring
    repeat -->|"No"| missed["Mensaje de sin respuesta<br/>y se cuelga"]
```

:::cards
- [Configura una política](#configura-una-política): De tu cuenta de Twilio a una llamada de prueba, en siete pasos.
- [Cómo se enruta una llamada](#cómo-se-enruta-una-llamada): A quién suena, durante cuánto tiempo y qué oye quien llama.
- [Llamadas perdidas](#llamadas-perdidas): A quién se avisa y cómo reaccionar a ellas en un flujo de trabajo.
- [Solución de problemas](#solución-de-problemas): Llamadas que nunca llegan o que nunca contactan con nadie.
:::

## Antes de empezar

| Necesitas | Por qué |
| --- | --- |
| Una cuenta de Twilio, con su Account SID y su Auth Token | Los números y las llamadas de la política funcionan con ella, y Twilio se los cobra. |
| El plan **Growth**, en OneUptime Cloud | Un proyecto lo necesita para tener su propia configuración de Twilio. |
| Un servidor de OneUptime al que Twilio pueda llegar, si lo alojas tú | Twilio envía cada llamada a `https://<your host>/notification/incoming-call/voice`, cómo terminó cada timbrado a `https://<your host>/notification/incoming-call/dial-status/...`, y el final de una llamada a `https://<your host>/notification/incoming-call/ended`. |
| **SMS** activado en el proyecto | El número de cada persona se verifica con un código enviado por SMS. |
| Un número verificado para cada persona | Una regla hace sonar a una persona en el número que verificó para llamadas entrantes en el proyecto o, si no tiene ninguno, en el que verificó para llamadas de guardia. Se salta a quien no tenga ninguno de los dos. |

## Configura una política

:::steps
### Añade tu cuenta de Twilio

Ve a **Ajustes del proyecto** > **Notificaciones** > **Canales de notificación** y abre **Más ajustes**. En la tarjeta **Configuración de Twilio**, haz clic en **Crear configuración de Twilio** y rellena el formulario:

- **Nombre** y **Descripción**: para qué es la cuenta, por ejemplo «Línea de soporte».
- **Usar esta cuenta para**: **Llamadas y SMS**, o **Solo llamadas** si los números de la cuenta no pueden enviar SMS. Las llamadas entrantes funcionan con cualquiera de las dos.
- **SID de cuenta de Twilio**: de la consola de Twilio. Empieza por `AC`.
- **Token de autenticación de Twilio**: de la consola de Twilio.
- **Número de teléfono principal de Twilio**: un número de esa cuenta, para las llamadas que hace y para sus SMS cuando los envía. En **Más campos**, opcionales: números para destinatarios de otros países y números para SMS si los números de la cuenta solo pueden hacer llamadas (consulta [Números distintos para llamadas y SMS](/docs/self-hosted/twilio-integration#números-distintos-para-llamadas-y-sms)).
- **Establecer como predeterminado del proyecto**: activado para la primera configuración de Twilio del proyecto, de modo que las llamadas a los miembros del proyecto también pasen por esta cuenta, y sus SMS cuando se usa para **Llamadas y SMS**. Desactívalo si esta cuenta es solo para llamadas entrantes.

### Crea la política

Ve a **Guardia** > **Políticas de llamadas entrantes** y haz clic en **Crear Política de llamadas entrantes**. Ponle un **Nombre**, por ejemplo «Línea de soporte»; la **Descripción** y las **Etiquetas** son opcionales, en **Más campos**. La política nueva se abre en su **Vista general**.

### Elige la cuenta de Twilio

La **Vista general** de la política muestra una tarjeta **Configuración** con tres pasos numerados. En el primero, haz clic en **Seleccionar**, elige la cuenta en **Configuración de Twilio** y haz clic en **Guardar**. La lista solo ofrece las configuraciones usadas para **Llamadas y SMS** o **Solo llamadas**. Una política cuya configuración se cambia después a **Solo SMS** la conserva, y su tarjeta indica qué cambiar.

### Añade un número de teléfono

En el segundo paso, haz clic en **Añadir número de teléfono**. Elige **Usar un número de teléfono existente** para traer un número que tu cuenta de Twilio ya tiene, o **Reservar nuevo número de teléfono** para conseguir uno nuevo. OneUptime apunta el número hacia sí mismo, así que no hay nada que configurar en Twilio. Consulta [Números de teléfono](#números-de-teléfono).

### Añade reglas de escalado

En el tercer paso, haz clic en **Administrar reglas**. Añade una regla por cada programación de guardia o persona a la que hacer sonar, en el orden en que deben sonar. Consulta [Reglas de escalado](#reglas-de-escalado).

### Verifica el número de cada persona

Cada persona a la que una regla puede hacer sonar añade y verifica su propio número para llamadas entrantes. Consulta [Números de las personas de guardia](#números-de-las-personas-de-guardia).

### Llama al número

Cuando los tres pasos están hechos, la tarjeta pasa a ser **Números de teléfono y configuración de Twilio**. Llama al número desde cualquier teléfono y abre después los **Registros de llamadas** de la política para ver a quién sonó.
:::

## Cómo se enruta una llamada

1. Twilio envía la llamada a OneUptime, que lee el **Mensaje de bienvenida** de la política.
2. OneUptime hace sonar a la persona que nombra la primera regla de escalado: esa persona, o quien esté de guardia en ese momento en la programación de guardia de la regla, sustituciones de usuario incluidas. Su teléfono muestra el número de la política como llamante.
3. Si contesta dentro de la **Duración del timbre** de la regla, se pasa la llamada, y el registro de llamadas guarda quién contestó.
4. Si no, quien llama oye «Connecting you to the next available engineer.», y suena la persona de la siguiente regla.
5. Después de la última regla, decide la **Política de repetición** de la política: **Volver a sonar desde la primera regla** hace sonar cada regla de nuevo, tantas veces más como indique, y **Terminar la llamada** no. Después, quien llama oye el **Mensaje de sin respuesta**, y la llamada termina.

```mermaid title="Las peticiones detrás de una llamada"
sequenceDiagram
    participant Caller as Quien llama
    participant Twilio
    participant OneUptime
    participant Engineer as Persona<br/>de guardia
    Caller->>Twilio: Marca el número<br/>de la política
    Twilio->>OneUptime: POST …/voice
    OneUptime-->>Twilio: Saludo, y<br/>después hacer<br/>sonar a la<br/>persona de la<br/>primera regla
    Twilio->>Engineer: Suena durante<br/>la duración<br/>del timbre<br/>de la regla
    Note over Twilio,Engineer: Nadie contesta<br/>a tiempo
    Twilio->>OneUptime: POST …/dial-status
    OneUptime-->>Twilio: Hacer sonar a<br/>la persona de la<br/>siguiente regla
    Twilio->>Engineer: Hace sonar a<br/>la siguiente<br/>persona
    Engineer-->>Twilio: Contesta
    Twilio-->>Caller: Pasa la llamada
```

Una regla se salta, sin hacer sonar a nadie, cuando ahora mismo no hay nadie a quien llamar para ella: su programación no tiene a nadie de guardia, la persona no tiene un número verificado en este proyecto, ni para llamadas entrantes ni para llamadas de guardia, o ya no es miembro del proyecto. Cuando ninguna regla tiene a alguien a quien hacer sonar, quien llama oye el **Mensaje de nadie disponible**. Con **Contestar llamadas** desactivado, una política responde a cada llamada con «Sorry, this service is currently disabled.» y cuelga.

OneUptime comprueba la firma de Twilio en cada petición con el Auth Token de la configuración de Twilio, y rechaza la petición que no puede verificar.

> [!TIP]
> Guarda el número de la política como contacto en tu teléfono, por ejemplo «Línea de soporte», para reconocer una llamada enrutada cuando suene.

## Reglas de escalado

Las reglas de escalado deciden a quién suena cuando alguien llama al número de la política, de arriba abajo en la lista. Abre la política, elige **Reglas de escalado** en su menú lateral y haz clic en **Añadir regla de escalado**. Una regla es un solo paso corto:

- **A quién llamar**: una programación de guardia o una sola persona. Una programación hace sonar a quien esté de guardia en ella cuando entra la llamada. Las personas son los miembros de tu proyecto.
- **Duración del timbre (en segundos)**: cuánto tiempo suena su teléfono antes de que la llamada pase a la siguiente regla. Empieza en 20 segundos, y Twilio acepta de 5 a 600.
- **Nombre** y **Descripción** son opcionales, en **Más campos**. Una regla sin nombre aparece según su lugar en la lista: **Level 1**, **Level 2**.

Las reglas se llaman de arriba abajo en la lista, y una regla nueva se añade al final. Para cambiar el orden, arrastra una regla por el asa de su esquina superior izquierda. Con el teclado, pon el foco en el asa, pulsa Espacio, muévela con las flechas y vuelve a pulsar Espacio.

> [!WARNING]
> **Cuidado con el buzón de voz**: mantén la **Duración del timbre** por debajo del tiempo que tarda el teléfono de la persona en enviar una llamada sin contestar al buzón de voz. Si su buzón contesta primero, quien llama queda conectado con él y la llamada no pasa a la siguiente regla. Twilio añade unos segundos propios a cada timbre. Por eso una regla nueva empieza en 20 segundos. Las reglas añadidas cuando el valor por defecto era de 30 segundos conservan sus 30: si sus llamadas acaban en el buzón de voz, baja la **Duración del timbre** de esas reglas.

Por ejemplo, tres reglas que prueban dos rotaciones y después a una responsable:

| Nivel | A quién llamar | Duración del timbre |
| --- | --- | --- |
| Level 1 | Programación de guardia principal | 20 segundos |
| Level 2 | Programación de guardia secundaria | 20 segundos |
| Level 3 | Responsable de ingeniería (una persona) | 20 segundos |

## Números de teléfono

Una política puede tener varios números, y todos hacen sonar las mismas reglas. Cada número pertenece a una sola política. Añádelos con **Añadir número de teléfono** en la **Vista general** de la política:

:::tabs
@tab Usar un número que ya tienes
1. Haz clic en **Añadir número de teléfono** y después en **Usar un número de teléfono existente**. OneUptime lista los números de la cuenta de Twilio de la política.
2. Haz clic en **Seleccionar** junto al número y después en **Asignar número**.

Un número cuyas llamadas ya van a otro sitio lo indica con «Currently has a webhook configured». Asignarlo envía sus llamadas a OneUptime en su lugar.
@tab Reservar un número nuevo
1. Haz clic en **Añadir número de teléfono**, después en **Reservar nuevo número de teléfono** y en **Buscar números**.
2. Elige un **País**. Si quieres, rellena **Código de área (opcional)**, por ejemplo 415, o **Contiene (opcional)** con dígitos que deba contener el número. Haz clic en **Buscar**: se listan hasta 10 números locales.
3. Haz clic en **Reservar** junto a un número y confirma con **Reservar**. Twilio cobra el número a tu cuenta de Twilio.
:::

OneUptime configura el webhook de voz del número en `https://<your host>/notification/incoming-call/voice` y su webhook de cambios de estado de la llamada en `https://<your host>/notification/incoming-call/ended`, ambos construidos a partir de `HOST` y `HTTP_PROTOCOL` en una instalación autoalojada. Para pasar una política a otra cuenta de Twilio, libera primero sus números: la cuenta solo puede cambiar mientras la política no tiene ninguno.

Para liberar un número, haz clic en **Liberar número** junto a él y confirma con **Liberar número**.

> [!CAUTION]
> Liberar un número lo devuelve a Twilio, aunque lo hayas traído con **Usar un número de teléfono existente**, y puede que no lo recuperes. Eliminar una política, o la configuración de Twilio que usa, también libera sus números.

## Números de las personas de guardia

Una regla hace sonar a una persona en el número que verificó para llamadas entrantes en este proyecto. A quien no tenga ninguno se le llama al número que verificó para llamadas de guardia, en **Números de teléfono para notificaciones por llamada**. Se salta a quien no tenga ninguno de los dos. Cada persona añade el suyo:

:::steps
1. Abre **Ajustes de usuario** > **Avisos de guardia y llamadas** > **Números de teléfono entrantes**. **Avisos de guardia y llamadas** es una sección del menú lateral que empieza plegada.
2. La tarjeta **Número de teléfono para llamadas entrantes** dice cuál de tus teléfonos suena. Haz clic en **Añadir número de teléfono**, o en **Usar otro número** si ahora suena tu número para llamadas de guardia, y escribe el número con su prefijo de país, por ejemplo `+15551234567`.
3. Escribe el código de 6 dígitos que OneUptime le envía por SMS, en el idioma en que usas OneUptime, en **Código de verificación** y haz clic en **Verificar**. **Enviar un código nuevo** envía otro. Un número que ya verificaste para llamadas de guardia no necesita código.
:::

Cada persona puede tener un número verificado por proyecto. Para cambiarlo, elimina primero el número antiguo. Estos números son distintos de los números de teléfono de **Métodos de notificación**, que usan los avisos de guardia. Consulta [Métodos de notificación](/docs/notifications/notification-methods).

Los números para llamadas entrantes se verifican por SMS, así que primero el proyecto debe tener **SMS** activado. Un Propietario del proyecto o alguien con el rol **Administrador de facturación** o el permiso **Manage Billing** lo activa en la tarjeta **Canales de notificación** de **Ajustes del proyecto > Notificaciones > Canales de notificación**.

## Mensajes de voz y ajustes de la política

Abre la política y elige **Ajustes** en **Avanzado** en su menú lateral. Tiene tres tarjetas:

- **Contestar llamadas**: **Contestar las llamadas a los números de esta política** se guarda en cuanto lo cambias. Desactivado, quienes llaman oyen que la línea no está disponible y no suena nadie; sus números, reglas y registros de llamadas se conservan. Desactivarlo pide confirmación antes, con **Dejar de contestar llamadas**. Mientras está desactivado, la **Vista general** de la política lo indica, con **Volver a contestar llamadas** para volver a activarlo.
- **Política de repetición**: qué pasa cuando nadie contesta después de la última regla. **Editar** pregunta **Si nadie contesta después de la última regla**: **Terminar la llamada**, o **Volver a sonar desde la primera regla** y **¿Cuántas veces más?**.
- **Mensajes de voz**: lo que oyen quienes llaman, y el idioma en que están escritos. **Editar mensajes** los cambia.

| Ajuste | Qué hace | En una política nueva |
| --- | --- | --- |
| **Mensaje de bienvenida** | Se lee cuando alguien llama, antes de que suene nadie. | "Please wait while we connect you to the on-call engineer." |
| **Mensaje de sin respuesta** | Se lee cuando todas las reglas han sonado y nadie ha contestado, antes de que termine la llamada. | "No one is available. Please try again later." |
| **Mensaje de nadie disponible** | Se lee cuando no se puede llamar a nadie, por ejemplo cuando nadie está de guardia. | "We are sorry, but no on-call engineer is currently available. Please try again later or contact support." |
| **Idioma** | El idioma en que están escritos los mensajes, en el que los oyen quienes llaman. En **Más campos** de **Editar mensajes**. | Inglés |
| **Contestar las llamadas a los números de esta política** | Desactivado, cada persona que llama oye "Sorry, this service is currently disabled." y la llamada termina. | Activado |
| **Si nadie contesta después de la última regla** | **Terminar la llamada**, o **Volver a sonar desde la primera regla**. | **Terminar la llamada** |

Twilio lee los mensajes con una voz sintética, así que escríbelos como quieras que suenen. Un mensaje que dejes vacío se lee con las palabras de OneUptime, que la tarjeta muestra en su lugar. Esas palabras, y un mensaje que no has cambiado desde que se creó la política, se marcan como **Predeterminado**.

### Mensajes en tu idioma

Escribe los mensajes en el idioma de tu equipo y elígelo en **Idioma**: quienes llaman los oyen con una voz de ese idioma, una voz femenina si la configuración de Twilio de la política habla con una voz femenina y una masculina si habla con una masculina. Las propias palabras de OneUptime en la llamada también se dicen en él: un mensaje que dejes vacío, «Le estamos conectando con el siguiente ingeniero disponible.» antes de que suene la siguiente persona, y la frase de una política que no contesta llamadas. Debajo del idioma, la tarjeta nombra la voz que lo habla, como **Leído por Vicki · Amazon Polly.**

Una configuración de Twilio que mantiene la voz predeterminada de su cuenta solo habla inglés, así que sus llamadas son en inglés sea cual sea el idioma, y la tarjeta lo indica. Elige una voz para ella en **Voz de las llamadas**: consulta [La voz con la que hablan las llamadas](/docs/self-hosted/twilio-integration#la-voz-con-la-que-hablan-las-llamadas). Se ofrecen todos los idiomas en que se puede hablar una llamada; el persa no, porque ninguna voz lo habla. Una política cuyo idioma es el inglés, como lo es toda política hasta que eliges otro, suena como siempre.

## Registros de llamadas

Cada llamada aparece en la página **Registros de llamadas** de la política, en **Básico** en su menú lateral: el **Llamante**, el **Número llamado**, su **Estado**, quién la contestó (**Respondida por**), la **Duración** y cuándo empezó (**Iniciado en**). Haz clic en **Ver cronología** en una llamada para ver su **Cronología de llamadas**: cada persona a la que sonó, en qué número y cómo terminó cada intento.

| Estado | Qué pasó |
| --- | --- |
| **Iniciado**, **Escalado** | La llamada sigue en curso: entró y está sonando un teléfono, o pasó a una regla posterior. |
| **Completado** | Alguien contestó y se pasó la llamada. |
| **Sin respuesta** | Se probaron todas las reglas de escalado y nadie contestó. Quien llamó oyó tu **Mensaje de sin respuesta**. |
| **El llamante colgó** | Quien llamaba colgó antes de que nadie contestara. |
| **Fallido** | No se pudo hacer sonar a nadie: ninguna regla de escalado tenía a una persona de guardia con un número verificado para llamadas entrantes o de guardia (quien llamó oyó tu **Mensaje de nadie disponible**), o **Contestar llamadas** está desactivado. |

## Llamadas perdidas

Una llamada se pierde cuando termina sin contactar con nadie: su estado es **Sin respuesta**, **El llamante colgó** o **Fallido**.

### A quién se avisa

Cuando se pierde una llamada, OneUptime avisa a los propietarios de la política: los usuarios y los miembros de los equipos añadidos en la página **Propietarios** de la política. Si la política no tiene propietarios, se avisa en su lugar a los Propietarios del proyecto.

El aviso dice quién llamó, qué número marcó, por qué nadie contestó, y a quién sonó y cómo terminó cada intento. Enlaza la llamada en el registro de llamadas.

Los propietarios reciben un correo por defecto. Cada persona puede elegir otros canales (SMS, llamada, push y más) o desactivarlo en **Ajustes de usuario** > **Ajustes de notificaciones**, en **Guardia** > **Políticas de llamadas entrantes** > **Llamada perdida**. Consulta [Ajustes de notificaciones](/docs/notifications/notification-settings).

### Reacciona a las llamadas perdidas en un flujo de trabajo

Los registros de llamadas entrantes están disponibles como disparadores de flujos de trabajo:

- **Al crear Registro de llamadas entrantes** se ejecuta cuando entra una llamada.
- **Al actualizar Registro de llamadas entrantes** se ejecuta a medida que avanza la llamada. La actualización que define **Ended At** es el final de la llamada.

Para actuar solo sobre las llamadas perdidas, por ejemplo para publicarlas en Slack o Microsoft Teams o abrir una incidencia:

:::steps
1. Añade el disparador **Al actualizar Registro de llamadas entrantes**. Pon **Campos que vigilar** en **Ended At** y selecciona los campos que quieras usar, como **Status**, **Caller Phone Number** y **Routing Phone Number**.
2. Añade un paso **Si / Si no**. Comprueba el **Status** del disparador, con la comparación **no es igual a** y `Completed`.
3. Conecta tus pasos al puerto **Sí**.
:::

Un flujo de trabajo puede leer registros de llamadas con **Find One** y **Find Many**, pero no puede crearlos ni cambiarlos.

## Quién puede añadir y liberar números de teléfono

Los números de teléfono de una política siguen los mismos roles que la propia política:

- **Buscar números** - buscar en Twilio un número que reservar, o listar los números que ya tiene tu cuenta de Twilio - necesita permiso para leer las políticas de llamadas entrantes y para leer las configuraciones de llamadas y SMS, porque lee tu cuenta de Twilio a través de una de ellas. **Propietario del proyecto**, **Administrador del proyecto**, **Miembro del proyecto**, **Visor**, **Administrador de ajustes**, **Miembro de ajustes** y **Visor de ajustes** tienen ambos. En un rol personalizado, son **Read Incoming Call Policy** y **Read Call and SMS**.
- **Reservar un número, usar uno existente y liberar uno** necesitan permiso para editar las políticas de llamadas entrantes: **Propietario del proyecto**, **Administrador del proyecto**, **Miembro del proyecto**, **Administrador de ajustes** y **Miembro de ajustes**, o **Edit Incoming Call Policy** en un rol personalizado. Cambian los números de una política que puedes editar: con un rol limitado a ciertas etiquetas, las políticas que llevan esas etiquetas.

Un bloqueo de equipo sin etiquetas sobre uno de estos permisos lo retira. Para cualquier otra persona, **Añadir número de teléfono** y **Liberar número** siguen en la página, bloqueados, y su descripción emergente dice qué necesitan. La API rechaza su petición con una frase que dice qué necesita: "Looking up phone numbers needs permission to read incoming call policies and call and SMS settings." o "Adding or releasing a phone number needs permission to edit incoming call policies." Reservar un número se cobra a tu propia cuenta de Twilio, no a tu saldo de OneUptime, así que no necesita permiso de facturación.

## Crear políticas con la API o Terraform

| Recurso | Ruta de la API |
| --- | --- |
| Políticas de llamadas entrantes | `/api/incoming-call-policy` |
| Sus reglas de escalado | `/api/incoming-call-policy-escalation-rule` |
| Sus números de teléfono, solo lectura | `/api/incoming-call-policy-phone-number` |
| Registros de llamadas, solo lectura | `/api/incoming-call-log` |

Una regla creada mediante la API sin `escalateAfterSeconds` suena durante 20 segundos, y lo mismo una que Terraform crea sin `escalate_after_seconds`.

Los mensajes de una política son sus `greetingMessage`, `noAnswerMessage` y `noOneAvailableMessage`, y su idioma es su `greetingLanguage`: `de`, `ja`, `zh-TW` u otro idioma en que se pueda hablar una llamada, o vacío para inglés. Se rechaza un idioma en que no se pueda hablar ninguna llamada.

### Ajustes de una regla de escalado

| Ajuste | Campo de la API | Qué contiene |
| --- | --- | --- |
| A quién llamar | `onCallDutyPolicyScheduleId` o `userId` | Uno de los dos, nunca ambos: la programación cuya persona de guardia suena, o la persona. |
| Duración del timbre (en segundos) | `escalateAfterSeconds` | Cuánto tiempo suena el teléfono antes de que la llamada siga (por defecto: 20; de 5 a 600). |
| Nombre y Descripción | `name`, `description` | Opcionales. Una regla sin nombre aparece como Level 1, Level 2 y así sucesivamente, según su lugar en la lista. |
| Orden | `order` | Dónde está la regla en la lista: las reglas se llaman de arriba abajo. Una regla nueva sin orden va al final. |

## Solución de problemas

:::details Las llamadas no llegan a OneUptime
- En la consola de Twilio, abre el número: **A call comes in** debe ser el webhook `https://<your host>/notification/incoming-call/voice`, con HTTP POST. OneUptime lo configura al añadir el número, a partir de `HOST` y `HTTP_PROTOCOL`. Si han cambiado desde entonces, corrige el webhook en Twilio.
- Un OneUptime autoalojado debe ser accesible desde Internet por https. El registro de llamadas del número en la consola de Twilio, y el **Debugger** de Twilio, muestran lo que respondió OneUptime.
- Una respuesta `403` significa que la firma de la petición no cuadró. Comprueba que la configuración de Twilio tiene el **Token de autenticación de Twilio** actual de la cuenta, y que un proxy delante de OneUptime transmite el host y el esquema a los que llamó Twilio (`X-Forwarded-Host` y `X-Forwarded-Proto`).
:::

:::details La llamada se contesta, pero no suena a nadie
El registro de llamadas dice **Fallido**. Comprueba que **Contestar llamadas** está activado en los **Ajustes** de la política, que la programación de guardia de cada regla tiene a alguien de guardia ahora mismo y que las personas a las que hacen sonar las reglas tienen un número verificado en **Ajustes de usuario** > **Avisos de guardia y llamadas** > **Números de teléfono entrantes** o, para llamadas de guardia, en **Ajustes de usuario** > **Métodos de notificación**, en este proyecto. Las reglas solo hacen sonar a miembros del proyecto.
:::

:::details Quien llamaba colgó, y el registro de llamadas lo dice un día después
El número se añadió antes de que OneUptime pidiera a Twilio que avisara del final de una llamada. En la consola de Twilio, abre el número y pon **Call status changes** en `https://<your host>/notification/incoming-call/ended`, con HTTP POST. Sin eso, una llamada en la que cuelgan mientras se lee un mensaje sigue en **Iniciado** o **Escalado** durante 26 horas. Después, OneUptime la cierra en el registro de llamadas y avisa a los propietarios de la política.
:::

:::details Las llamadas acaban en el buzón de voz
Si las llamadas acaban en el buzón de voz de una persona, pon la **Duración del timbre** de la regla por debajo del tiempo que tarda su teléfono en pasar al buzón. Un buzón que contesta cuenta como respuesta, y la llamada se queda ahí.
:::

:::details No se puede reservar un número nuevo
En muchos países, Twilio necesita un paquete regulatorio (regulatory bundle) aprobado antes de vender números locales, y algunos números necesitan saldo positivo en Twilio. Configúralo en la consola de Twilio, o consigue allí el número y añádelo con **Usar un número de teléfono existente**.
:::

:::details No se puede cambiar la cuenta de Twilio de la política
La cuenta solo puede cambiar mientras la política no tiene números de teléfono: la página dice «Remove all phone numbers to change». Liberar los números los devuelve a Twilio, así que planifica el cambio antes.
:::

:::details No llega el código para el número de una persona
El SMS debe estar activado en el proyecto. En OneUptime Cloud, un proyecto sin su propia configuración de Twilio predeterminada paga los SMS con su saldo, que debe superar 1 USD. Los códigos pueden tardar un minuto en llegar; haz clic en **Enviar un código nuevo** para enviar otro, y **Ajustes del proyecto** > **Notificaciones** > **Registros de notificación** muestra qué pasó con él. Quien puede leer esos registros ve **Abrir Registros de notificación** en el diálogo, que abre su pestaña de SMS.
:::

## Próximos pasos

:::cards
- [Reglas de escalado](/docs/on-call/escalation-rules): Cómo una política de guardia avisa a las personas, nivel a nivel.
- [Programaciones de guardia](/docs/on-call/schedules): Construye las rotaciones a las que llaman tus reglas.
- [Flujos de trabajo](/docs/workflows/index): Reacciona a las llamadas perdidas: publícalas en un canal o abre una incidencia.
- [Integración de SMS y voz de Twilio](/docs/self-hosted/twilio-integration): Configura Twilio para una instalación autoalojada.
:::
