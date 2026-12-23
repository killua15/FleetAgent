# Spec 14 · Agentes autónomos: canal, temas de Telegram, bandeja y jerarquía

**Estado:** implementada en la rama `feat/autonomous-agents` (23-12-2026), pendiente de tu prueba local. La identidad de bot en GitLab (fase 6) queda fuera, como opción futura.

## Por qué
Los agentes dependían de ti para todo:
- **Los mensajes no se enviaban.** Un mensaje para otra terminal llegaba escrito, pero sin enviar. Hangar escribía «texto\n» de una vez, y Claude Code lo trata como texto pegado.
- **Todo pedía aprobación.** Cada mensaje entre agentes tenía que pasar por PENDIENTE DE APROBAR.
- **Faltaba la jerarquía.** Nadie repartía el backlog por tipo de tarea, y el agente de MR no tenía forma de pasarle trabajo al de desarrollo.

Querías tres cosas:
- que funcione solo;
- controlarlo desde Telegram, con un tema por agente, aunque Telegram sea opcional;
- un jefe que solo intervenga en las excepciones.

La investigación y el ejemplo están en `agentes.html`, en las pestañas «Rediseño».

## Qué hace

### 1. Enter fiable (fase 1)
- **Envío en dos tiempos.** `terminals::send_line_to_terminal` escribe el texto y, 300 ms después, un `\r` aparte.
  - Si el texto tiene varias líneas, va como pegado entre corchetes (`ESC[200~…ESC[201~`), para que ningún salto de línea envíe la mitad.
- **Lo usan todos los que escriben en terminales:** la mesa, el chat, las máquinas remotas, las correcciones de MR, la fábrica y la voz. `BrainSession.tsx` hace lo mismo desde la interfaz.
- **Tercer nivel en los bloques de herramientas: «actuar».**
  - Una herramienta `propose_*` hace la acción al momento, la deja registrada (`agent_actions`, nota `auto:`) y te avisa.
  - Si la autonomía está parada o el agente pasó su límite por hora, la acción queda como propuesta y el agente recibe el motivo.

### 2. El canal de Hangar (fase 2)
- **Cómo se carga.** Cada sesión de Claude Code de un agente carga un *channel* de Claude Code: `hangar --agent-channel --port <n>`, el binario de Hangar en modo stdio.
  - Va en el `--mcp-config` de la terminal.
  - Se activa con `--dangerously-load-development-channels server:hangar-channel`.
  - El token viaja en el entorno (`${HANGAR_MCP_TOKEN}`), nunca en el fichero.
- **Qué hace el canal:**
  - consulta continuamente `/channel/wait` en el servidor de agentes de Hangar;
  - cada mensaje es una notificación `notifications/claude/channel` que **despierta la sesión aunque esté quieta**;
  - la sesión responde con la herramienta `reply` (`to`: `user`, o el nombre de consola de otro agente);
  - los avisos de permiso (`claude/channel/permission`) llegan a la bandeja y a los chats, y la respuesta vuelve a la sesión.
- **El aviso de canal de desarrollo.** Claude Code lo muestra una vez al arrancar. Hangar lo contesta en la propia terminal del agente (`channel::is_dev_prompt`).
- **Sin canal, se escribe.** Si la sesión no tiene canal (otro CLI, canal apagado o Claude Code antiguo), el mensaje se escribe en la terminal con su Enter (`channel::deliver`).
- **Si el agente no tiene terminal,** Hangar le abre su mesa en su primer proyecto (al jefe, su sesión) y le entrega el mensaje en cuanto arranca (`channel::message_agent`).
- **Herramientas nuevas en «Coordinación»:**
  - `message_agent` escribe a otro agente;
  - `request_work` pide trabajo de un tipo (`dev`, `prd`…), y Hangar busca quién lo hace.
  - Con «actuar» se entregan al momento; con «proponer», esperan tu aprobación.

### 3. Telegram con un tema por agente (fase 3)
- **Requisitos.** En una conexión de Telegram con respuestas activadas y vinculada, marca «Un tema por agente».
  - Necesita un supergrupo con Temas y el bot como administrador con «Gestionar temas».
- **Envío.** La primera vez que un agente tiene algo que decir, Hangar crea su tema (`createForumTopic`) y lo guarda en `chat_topics`. Después envía siempre con `message_thread_id`.
- **Recepción.** Lo que escribes en el tema de un agente le llega a él. En «General», le llega al jefe. Con temas activados, Hangar lee Telegram aunque nada esté pendiente.

### 4. Autonomía y bandeja única (fase 4)
- **Agentes › BANDEJA** reúne lo que te espera:
  - los permisos pedidos por el canal, que apruebas o deniegas ahí;
  - el recuento de preguntas, propuestas y repartos;
  - el botón **⏹ Parar todo**.
- **Agentes › AUTONOMÍA:**
  - **Reglas de reparto** (ver la sección 5).
  - **Ajustes y avisos:**
    - el canal, encendido o apagado;
    - el supervisor estricto;
    - el límite de pasos autónomos por hora (30 por defecto);
    - las rondas del jefe;
    - **¿Dónde te aviso?** Los chats reciben el aviso «siempre», «nunca» o «solo si no estás en el Mac», que es lo predeterminado. Se considera que no estás tras N minutos sin tocar teclado ni ratón (`ioreg HIDIdleTime`). Si el aviso es un permiso, solo se reenvía si sigue pendiente.
    - qué pasa con un permiso sin contestar: se deniega a los 30 minutos (predeterminado) o sigue esperando hasta 12 horas. **Nunca se aprueba solo.**
  - **Registro:** todos los mensajes (`agent_messages`) y eventos (`agent_events`).
- **CONVERSACIÓN en la tarjeta de cada agente.** Muestra lo que dijo y lo que le dijeron, y tiene un cuadro para escribirle. Equivale a su tema de Telegram.

### 5. Jerarquía (fase 5)
- **«Qué trabajo acepta» en la ficha** (`agents.accepts_json`): etiquetas (`#prd`, `#dev`…), una frase sobre lo que hace y los eventos que lo despiertan.
- **Reglas** (`agent_routes`):
  - una etiqueta, lista o texto del título lleva a un agente;
  - van solas («auto») o como propuesta;
  - pueden ser de un proyecto o de todos.
  - También cuenta como regla una etiqueta que acepta un único agente del proyecto.
  - **📌 Siempre así**, en una propuesta del jefe, crea la regla a partir de la etiqueta o la lista de la tarea.
- **Triaje.**
  - **Cuándo:** en las rondas (08:00 y 18:00 por defecto) o con «Ronda ahora».
  - **Qué hace:**
    - lee el backlog de los proyectos del jefe;
    - las tareas con regla se asignan (o se proponen, en modo estricto);
    - las que no tienen regla van al jefe en un solo mensaje.
  - Cada tarea se reparte una vez: si rechazas el reparto, no vuelve a salir.
- **Eventos.** Se registran una vez y se entregan a los agentes suscritos o, si nadie escucha, al jefe:
  - `stage_review`: una tarjeta llegó a revisión;
  - `mr_comment`: el latido vio comentarios nuevos (el agente de la tarjeta ya estaba avisado);
  - `card_stalled`: 3 horas sin avanzar;
  - `task_new`: una tarea sin regla.
- **El jefe, solo por excepción.** Recibe lo que ninguna regla resuelve y las tarjetas paradas. Sus reglas de sistema lo explican.

## Seguridad
- **Credenciales.** Ningún token llega al agente: el canal usa el token de su terminal, que solo vale para su propia sesión. Las acciones contra la forja o el tracker las hace Hangar.
- **Lo que no cambia:**
  - nadie aprueba ni fusiona por su cuenta;
  - la sandbox sigue cerrada a la forja;
  - los permisos nunca se aprueban solos.
- **Parar todo** detiene la entrega de eventos, los repartos y las acciones «actuar». No cierra terminales.

## Pruebas
- **Rust:** `cargo test --lib`, 1101 tests en verde. Hay tests nuevos de:
  - `channel`: protocolo, buzón, aviso de canal de desarrollo, flags;
  - `routing`: reglas, modo estricto, «Siempre así», eventos, `request_work`, rondas, tarjetas paradas;
  - `autonomy`: ajustes, Parar todo, límite, presencia;
  - temas de Telegram;
  - el nivel «actuar».
- **Interfaz:** `npx tsc --noEmit` y `npm test` (235).
- **Prueba en vivo del canal** con Claude Code 2.1.357 real, el binario de Hangar y un Hangar simulado:
  - la sesión despertó con el mensaje empujado;
  - ejecutó lo pedido;
  - respondió con `reply` usando el token del entorno.
- **Sin probar en vivo:**
  - el relé de permisos: tus ajustes de Claude Code permitieron los comandos sin preguntar, así que solo está cubierto por tests;
  - los temas de Telegram contra un grupo real.
