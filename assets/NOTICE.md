# Third-Party Assets & Attribution Notice

This repository contains data files, protocol mappings, and game assets necessary for Minecraft protocol compatibility, server emulation, and world generation.

---

### 1. Minecraft Assets & Data Packs
* **Files**: `assets/blocks.json`, `assets/items.json`, `assets/entities.json`, `assets/fluids.json`, `assets/properties.json`, and `assets/en_us_java.json`.
* **Copyright**: © Mojang Studios / Microsoft Corporation.
* **Terms**: These files are extracted or derived from Minecraft client and server releases. They are provided solely for compatibility, server emulation, and interoperability under the terms of the [Minecraft End User License Agreement (EULA)](https://www.minecraft.net/en-us/eula) and [Mojang Brand and Assets Guidelines](https://www.minecraft.net/en-us/usage-guidelines).
* **Note**: Vanilla Minecraft data packs and structures are not distributed in this repository; they are downloaded on demand at build and codegen time directly from Mojang's official release servers. These files are **not** licensed under Pumpkin's GPLv3 license and remain the intellectual property of Mojang Studios.

---

### 2. Bedrock & Geyser Mappings
* **Files**: `assets/bedrock/`
* **Copyright**: © 2019-2026 GeyserMC (https://geysermc.org) and contributors.
* **License**: MIT License (see `assets/bedrock/LICENSE-GEYSER`).
* **Bedrock Dedicated Server (BDS) Data**: Portions of Bedrock state metadata are mined from BDS under standard Minecraft usage guidelines.


---

### 4. Conventional Tags (`c:`)
* **Files**: `assets/conventional_tags/data/c/tags/`
* **Standard**: Fabric & NeoForge Conventional / Common Tags specification.
* **License**: Apache-2.0 / MIT.

### 4a. NeoForge Tags (`neoforge:`)
* **Files**: `assets/conventional_tags/data/neoforge/tags/`, `assets/neoforge/data/`, `assets/conventional_tags/data/c/tags/worldgen/biome/primary_wood_type/poplar.json` and the `c:` files of the source below.
* **Copyright**: © NeoForged project and contributors (https://neoforged.net).
* **License**: GNU Lesser General Public License v2.1 (LGPL-2.1), the license of NeoForge.
* **Source**: The generated tag files under `src/generated/resources/data/` of NeoForge commit `1af972db9cd01096ead9fd6597bd1909bae5442d` (branch `26.3.x`). The files of `assets/conventional_tags/data/c/tags/` whose members NeoForge 26.4.1 changed or added, the `neoforge:` fluid tags and the additions to vanilla tags in `assets/neoforge/data/` come from commit `827c61cfc12318b2618280233699b9c28a8983be` (branch `26.4.x`). The tags `needs_wood_tool`, `needs_gold_tool`, `ignores/pause_command` and `ignores/advance_time_rule` have no file in the main resources of NeoForge. They are empty here.

---

### 5. Pumpkin Source Code & Plugin API
* **Server Source Code**: All original Pumpkin server source code, custom tools, and code generators are licensed under the **GNU General Public License v3.0 (GPLv3)** (see the root `LICENSE` file).
* **Plugin API**: The `pumpkin-plugin-api` and `pumpkin-plugin-wit` crates are dual-licensed under **MIT OR Apache-2.0** to allow plugin authors to use their preferred license.

---

### 6. NeoForge Synced Config
* **Files**: `assets/neoforge/neoforge-synced.toml`.
* **Copyright**: © NeoForged project and contributors (https://neoforged.net).
* **License**: GNU Lesser General Public License v2.1 (LGPL-2.1), the license of NeoForge.
* **Source**: The `neoforge-synced.toml` that a NeoForge 26.4.1.5-beta server sends in its `neoforge:config_file` payload, captured from run (b) in `tools/pumpkin-neoforge-client/captures/neoforge-26.4.1.5-beta/`. IronPumpkin sends it unchanged to NeoForge clients.
