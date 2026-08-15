# Product framing

**Tokito** is a desktop **schematic studio** (not a web app): the user describes a board in Chat, Tokito shows engineering reasoning plus reviewable schematic/BOM proposals, and the user owns/refines the schematic on a native egui canvas.

**Why:** the product positioning everywhere (README, ARCHITECTURE) is "AI proposes; you approve" + "local-first." Reviews/changes that drift from those principles (e.g. routing data to a cloud service by default, removing the review step, hiding files from the user's app-data folder) should be flagged.

**How to apply:**

- Default to local-first behavior. Project data stays local. AI/catalog calls are internal Tokito plumbing and should not be exposed as product-level settings unless the product direction explicitly changes.
- The **primary user-facing binary** is `tokito-native` (egui desktop). The `tokito` crate is a library + an optional HTTP test surface — do **not** treat the HTTP API as the primary product surface in user-facing copy.
- North star: production-grade EDA workflow with serious ERC/DRC, fab-aware outputs, eventual PCB layout. Schematic editor + chat-driven AI proposal flow are "shipped today"; PCB layout, footprint/3D linkage, variants, and partner integrations are horizon.
