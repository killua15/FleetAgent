# Spec 10 · Móvil

Estado: **aprobada e implementada 22-12-2026** en la rama `feat/agents` (el lado de Hangar; las pantallas son del repo móvil, y la prueba con Remote Control y tu teléfono está pendiente) · depende de la spec 5 · plan completo en `agentes-plan.html` (fase 4)

**Es opcional y por agente.** Nada de esto se enciende solo: cada agente tiene sus casillas en su ficha, apagadas por defecto. Sirve igual para cualquier proyecto, cuenta o gestor de tareas.

## Qué hay ya

- **Remote Control** (spec 5): una casilla en la ficha del agente.
  - Sus sesiones arrancan con `--remote-control "<agente> · <tarea>"`, y la mesa con «· Desk».
  - Las ves y les escribes desde la app de Claude: Code y la lista de sesiones.
  - Es el mecanismo propio de Claude Code. Requiere el CLI 2.1.51 o posterior y la sesión iniciada con claude.ai.
- **Las preguntas** (spec 5) se contestan en el aviso de Hangar, en el escritorio. Pasados 30 minutos aparece el diálogo normal de Claude Code, que también se ve en la app de Claude.
- **El puente móvil de Hangar** (`src-tauri/src/bridge`, `docs/mobile/`): protocolo cifrado, emparejamiento y una lista de comandos permitidos por nivel (`allowlist.json`). Lo usan las otras máquinas (0.10) y lo usará la app móvil de Hangar, que va en un repositorio aparte.

## Decisiones (22-12-2026)

- **Entran:** las preguntas y el tablero por el puente de Hangar, y la comprobación de Remote Control junto al hook.
- **Telegram queda fuera** hasta que Channels salga de la vista previa.
- **No se acorta la espera de 30 minutos.**

## Problema

1. **Desde el móvil no se ve el tablero.** La app de Claude enseña sesiones sueltas: no qué tarjetas hay, en qué estado, qué espera a qué ni qué MR cumple la política.
2. **Una pregunta tarda 30 minutos en llegar al móvil.** Durante ese tiempo solo se puede contestar en el escritorio. Fuera de casa, esa media hora es tiempo perdido.
3. **Remote Control y el hook de preguntas no se probaron juntos** (quedó pendiente en la spec 5).
4. **Telegram** (Claude Code *Channels*) es una forma cómoda de hablar con una sesión desde el móvil, pero:
   - sigue en vista previa;
   - solo admite plugins de una lista de Anthropic;
   - necesita un bot por persona y la sesión iniciada con claude.ai;
   - y si varias sesiones leen el mismo bot, se pisan.

## Objetivos

1. **Las preguntas, también en el móvil desde el primer momento:**
   - El puente de Hangar expone `list_agent_questions` (nivel «watch») y `answer_agent_question` (nivel «steer»). Los dos comandos ya existen en el escritorio: basta con añadirlos a `allowlist.json`. La app móvil de Hangar puede contestar como el aviso del escritorio, sin esperar los 30 minutos.
   - Con Remote Control encendido, la pregunta además se anuncia en la sesión, para que la app de Claude la enseñe. Por comprobar: si un texto en la sesión mientras el hook espera es posible sin romper el turno.
2. **El tablero, por el puente** (nivel «watch»): `list_agent_cards` (estado, chips, MR, hilos y sincronización), `dependency_graph` y `merge_verdict`.
   - Acciones de nivel «steer» sobre tarjetas: pausar, reanudar y «revisar ahora». Son las mismas que en el escritorio, sin poderes nuevos.
   - Solo el lado de Hangar: los comandos, los eventos y sus campos. Las pantallas son del repo móvil.
3. **Comprobar Remote Control junto al hook**: una tarjeta con Remote Control que pregunta. La pregunta se contesta desde el aviso de Hangar, y pasado el tiempo, desde la app de Claude.
4. **Telegram, solo para la mesa y solo si lo enciendes** (ver pregunta 2):
   - una casilla «Telegram (vista previa)» en la ficha del agente;
   - la mesa de ese agente arranca con `--channels plugin:telegram@claude-plugins-official`;
   - Hangar no guarda el token del bot. Lo configura Claude Code, en su sitio (`~/.claude/channels/telegram/.env`), y Hangar enseña los pasos y comprueba que el plugin está instalado;
   - una sola mesa por bot: si dos agentes lo tienen encendido con el mismo bot, Hangar lo avisa y no arranca la segunda.
5. **Nombres claros en la app de Claude:** «<agente> · <tarea>», «<agente> · Desk». Ya está hecho en la spec 5; aquí solo se comprueba que se ven así.

## No objetivos

- **La app móvil de Hangar,** sus pantallas y su publicación: repositorio aparte (`docs/mobile/TDD-4-a-8-movil.md`).
- **Telegram para cada tarjeta:** un bot por sesión es inmanejable, y la vista previa puede cambiar.
- **Guardar tokens de terceros** (Telegram) en Hangar.
- **Poderes nuevos desde el móvil.** Lo que no se puede hacer en el escritorio tampoco se puede hacer desde el móvil: ni fusionar sin la política (spec 9), ni mover tareas fuera de las transiciones permitidas.

## Enfoque

- **Puente:**
  - los comandos nuevos van en `allowlist.json` (es una línea por comando) con su nivel;
  - eventos `agent-question` y `agent-cards-changed` hacia el móvil, con los campos que necesita la pantalla, para que el repo móvil no tenga que volver al escritorio;
  - `bridge/redact.rs` quita lo sensible antes de salir: rutas completas, tokens, cuerpos largos.
- **Preguntas:** `answer_agent_question` usa el mismo camino que el aviso del escritorio (`questions::mark_answered` y la respuesta al hook que espera). Gana la primera respuesta que llega; las demás reciben «ya contestada».
- **Telegram:**
  - el arranque del agente (`agents/mod.rs`, donde ya se añade `--remote-control`) añade `--channels …` solo a la mesa y solo con la casilla encendida;
  - `capabilities` comprueba la versión del CLI (2.1.80 o posterior) y que el plugin está instalado;
  - si falta algo, la ficha lo dice y la mesa arranca sin Telegram.
- **Comprobar al empezar (CLI real):**
  - que `--channels` y `--remote-control` conviven en la misma sesión;
  - que el hook de preguntas sigue funcionando con la sesión abierta por Telegram;
  - qué ve el usuario en Telegram cuando la mesa pregunta.

## Criterios de aceptación

1. Una tarjeta pregunta, y la pregunta aparece en la app móvil de Hangar por el puente (o, para probar sin la app, en `bridge_event`). Contestar desde ahí equivale a contestar en el escritorio: el agente sigue en el mismo turno y la tarea vuelve a en marcha.
2. Con Remote Control encendido, la misma pregunta se puede contestar desde la app de Claude pasado el tiempo de espera, y el hook no se rompe.
3. `list_agent_cards` por el puente devuelve las tarjetas con sus chips. Pausar y reanudar desde el puente hacen lo mismo que en el escritorio.
4. **Telegram** (si se aprueba):
   - con la casilla encendida y el plugin instalado, la mesa responde desde Telegram;
   - sin el plugin, la ficha lo dice y la mesa arranca normal;
   - dos agentes con el mismo bot: la segunda mesa no arranca con Telegram, y se avisa.
5. Ningún comando nuevo del puente permite fusionar, aprobar ni mover tareas fuera de las transiciones permitidas (prueba sobre `allowlist.json`). `cargo test` y `npm test` en verde.

## Preguntas abiertas

1. **¿Qué parte entra en esta spec?**
   - Preguntas y tablero por el puente de Hangar, y la comprobación de Remote Control con el hook (lo que recomiendo: lo que más tiempo ahorra fuera de casa, sin depender de una vista previa).
   - Solo la comprobación de Remote Control, y el resto cuando exista la app móvil de Hangar.
   - Todo, Telegram incluido.
2. **Telegram:**
   - fuera por ahora, hasta que Channels salga de la vista previa (lo que recomiendo);
   - solo la mesa, con la casilla «vista previa» descrita arriba.
3. **Contestar una pregunta desde la app de Claude antes de los 30 minutos:**
   - no: la app de Claude ve el diálogo cuando se acaba la espera, y la app de Hangar lo ve desde el primer momento (lo que recomiendo);
   - acortar la espera cuando Remote Control está encendido (por ejemplo, 5 minutos), a costa de que el aviso de Hangar deje de servir antes.
