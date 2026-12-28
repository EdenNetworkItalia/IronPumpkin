# Porting a NeoForge mod to IronPumpkin

A NeoForge mod is a Java archive. The NeoForge loader reads it when the server starts. An IronPumpkin mod is a Rust crate. Cargo compiles it into the server binary of one modpack.

IronPumpkin takes the semantics and the catalogue of NeoForge and gives them a Rust shape. There is no Java, no mod bus object, no `DeferredRegister` and no mixin. This guide shows what replaces each of them. Some of the API has landed. The rest is planned. A planned item names its task in `tasks.md` of the change folder (see [Look up a NeoForge class](#look-up-a-neoforge-class)).

---

The table below contrasts a NeoForge 26.4 mod with an IronPumpkin native mod:

| Concept | NeoForge | IronPumpkin |
| :--- | :--- | :--- |
| **Language** | Java (JVM) | Rust |
| **Binary output** | `.jar` file in the `mods/` folder | One server binary per modpack. The mod crate is compiled into it. |
| **Mod descriptor** | `neoforge.mods.toml` and a `@Mod` class | The `NativeMod` trait (`id`, `display_name`, `version`, `client_required`) and `register_mod!`. An optional `neoforge.mods.toml` through `NativeMod::mods_toml()` gives the mod id, the namespace and the dependencies. See [Lifecycle](./lifecycle.md). |
| **Lifecycle hooks** | `FMLCommonSetupEvent` and the other FML events | `NativeMod::init`, then `common_setup`, `dedicated_server_setup`, `inter_mod_enqueue`, `inter_mod_process` and `load_complete`, in load order. See [Lifecycle](./lifecycle.md). |
| **Event bus** | `IEventBus#addListener`, `@SubscribeEvent` | `ModInit::register_event` with a Pumpkin event handler, a priority, and the blocking and receive-canceled flags. The server, tick, chat, statistic, anvil, grindstone, brewing, enchanting, player, level, block, living entity, entity, mob and spawn events have NeoForge fire sites and fields. Some player, level, living and entity rows and the abstract classes stay planned. See [Events](./events.md) and [What is unsupported](./unsupported.md). |
| **Registration** | `DeferredRegister`, `DeferredHolder` | `ModInit::register_block`, `register_item`, `register_entity_type`, `register_tag`, `register_sound_event`, `register_mob_effect`, `register_attribute` and `register_data_component_type` with builders. See [Registration](./registration.md) and [Data components, sounds, mob effects and attributes](./components-effects-attributes.md). |
| **Config** | `ModConfigSpec` | `ModInit::register_config` with a `ConfigSpec` and a `ConfigType`: `Local`, `Synced` or `Startup`. The file is `config/<modid>-<type>.toml`. A `Synced` config goes to NeoForge clients as `neoforge:config_file`. See [Configuration](./configuration.md). |
| **Network** | `PayloadRegistrar`, `PacketDistributor`, `RegisterConfigurationTasksEvent` | `RegisterPayloadHandlersEvent` and `RegisterConfigurationTasksEvent` as Pumpkin events, a `PayloadRegistrar` per channel id with raw bytes, and `network::send_to_player` and the broadcasts. The server negotiates the channels with a NeoForge client. See [Network payloads](./network.md). |
| **Capabilities** | `BlockCapability`, `RegisterCapabilitiesEvent`, `ResourceHandler`, `Transaction` | The `capabilities` and `transfer` modules: the same keys, providers, lookups, caches and transactions, with trait objects. `NativeMod::register_capabilities` runs once per listener priority. See [Capabilities and the transfer API](./capabilities.md). |
| **Loot modifiers** | `IGlobalLootModifier`, `LootModifier`, `GLOBAL_LOOT_MODIFIER_SERIALIZERS`, `data/<namespace>/loot_modifiers/` | The `loot` module: `ModInit::register_loot_modifier_type` with a decoder, `GlobalLootModifier`, the same files, `neoforge:add_table` and `neoforge:loot_table_id`. See [Global loot modifiers](./loot-modifiers.md). |
| **Data maps** | `DataMapType`, `RegisterDataMapTypesEvent`, `holder.getData` | The `data_maps` module: the same types, mergers, removers and file format; the value type is the codec. See [Data maps](./data-maps.md). |
| **Permission nodes** | `PermissionNode<T>`, `PermissionAPI.getPermission`, `PermissionGatherEvent.Nodes` | The `permissions` module: typed nodes, dynamic contexts and `PermissionApi` over the Pumpkin permission manager. See [Permission nodes](./permissions.md). |
| **Data attachments** | `AttachmentType`, `IAttachmentHolder#getData` and `setData` | The `attachments` module: typed `AttachmentType` handles from `ModInit::register_attachment_type`, the same holders, saving, copy on death and `neoforge:sync_attachments`. See [Data attachments](./attachments.md). |
| **Menus** | `AbstractContainerMenu`, `MenuProvider`, `player.openMenu` | The `menus` module: a `MenuDefinition` of a vanilla menu type, a `MenuLogic` with the overridable methods, and `menus::open_menu`. Mod menu types wait for M5. See [Menus](./menus.md). |
| **Mixins and reflection** | Mixin configs, access transformers, reflection | Source patches that the pack build applies. See [Mixins, reflection and access transformers](./mixins-and-patches.md). |
| **Build and distribution** | Gradle, a jar on a mod site | `cargo xtask build` and a GitHub Action. A release has one binary per platform. See [Setup and build](./setup-and-build.md). |
| **Client side** | The same jar runs on the client | A NeoForge client needs a Java mod with the same registry names. See [What is unsupported](./unsupported.md). |
| **Sandbox** | None | None for a native mod. Wasm plugins keep their sandbox. |
| **Licence** | The mod author chooses | A GPL-3.0-compatible licence. The `ironpumpkin-mods` API crate is MIT OR Apache-2.0. |

---

## Porting order

1. Create a pack from the template and build it once. See [Setup and build](./setup-and-build.md).
2. Port the content: blocks, items, entity types and tags. See [Registration](./registration.md).
3. Port the lifecycle, the config, the event listeners, the network payloads and the capabilities. See [Lifecycle](./lifecycle.md), [Configuration](./configuration.md), [Events](./events.md), [Network payloads](./network.md) and [Capabilities](./capabilities.md).
4. Port each mixin, access transformer and reflection call. Use a NeoForge event or an `ironpumpkin-mods` function when one exists. Use a source patch when none exists. See [Mixins, reflection and access transformers](./mixins-and-patches.md).
5. Check the rest of the mod against [What is unsupported](./unsupported.md).
6. Keep the Java client half of the mod, with the same registry names, for NeoForge clients.

## Topic pages

- [Setup and build](./setup-and-build.md): from a Gradle project to a Rust crate in a pack, and from the template repository to a running binary.
- [Registration](./registration.md): `DeferredRegister` and `DeferredHolder` against the `ModInit::register_*` builders.
- [Data components, sounds, mob effects and attributes](./components-effects-attributes.md): `DataComponentType`, `SoundEvent`, `MobEffect` and `Attribute` against the `data_components`, `sound_events`, `mob_effects` and `entity_attributes` modules, and the NeoForge attributes.
- [Lifecycle](./lifecycle.md): `@Mod`, the FML lifecycle events, `neoforge.mods.toml` and `ModList` against `NativeMod`.
- [Configuration](./configuration.md): `ModConfigSpec` and the config types against `ConfigSpec` and `ConfigType`.
- [Events](./events.md): `@SubscribeEvent` and `IEventBus` against `ModInit::register_event`.
- [Mutators and their events](./mutators.md): each world method of a mod and the event that it fires.
- [Network payloads](./network.md): `PayloadRegistrar`, `IPayloadContext`, `PacketDistributor` and the configuration tasks against the `network` module.
- [Capabilities and the transfer API](./capabilities.md): `BlockCapability`, `RegisterCapabilitiesEvent`, the transfer handlers and transactions against the `capabilities` and `transfer` modules, and what hoppers and droppers do with them.
- [Global loot modifiers](./loot-modifiers.md): `IGlobalLootModifier`, `LootModifier` and the `loot_modifiers` files against the `loot` module.
- [Data maps](./data-maps.md): `DataMapType`, `AdvancedDataMapType`, the mergers, the removers and `RegisterDataMapTypesEvent` against the `data_maps` module, the file format and the sync.
- [Data attachments](./attachments.md): `AttachmentType` and `IAttachmentHolder` against the `attachments` module, with saving, copy on death and the sync to NeoForge clients.
- [Saved data and crashes](./saved-data.md): what one save holds, `LevelEvent.Save` and `LevelEvent.Unload` against `WorldSaveEvent` and `WorldUnloadEvent`, and how a mod or a plugin stores items without a copy or a loss.
- [Block shapes](./shapes.md): `VoxelShape`, `Shapes` and the shape getters of `BlockBehaviour` against the `shapes` module and `BlockBuilder::shape`.
- [Menus](./menus.md): `AbstractContainerMenu`, `MenuProvider`, slots and data slots against `MenuDefinition`, `MenuLogic` and `menus::open_menu`.
- [Data packs](./data-packs.md): the `data/` folder of a mod jar against `NativeMod::data_pack` and `include_data_pack!`, and the order of the mod packs, the vanilla data and the world data packs.
- [Mixins, reflection and access transformers](./mixins-and-patches.md): when a source patch is allowed, and how a pack applies it.
- [What is unsupported](./unsupported.md): what a mod cannot do today, and where to look.

## Look up a NeoForge class

The folder [`docs/neoforge-inventory/`](../neoforge-inventory/) holds the contract of the API. The files are:

- `mapping-table.md` lists the NeoForge class or member and its counterpart in `ironpumpkin-mods` or Pumpkin. Its status column says `supported`, `planned` or `not supported`.
- `inventory.md` has the status of each element and the reason. Where the two files differ, `inventory.md` is right.
- `modpack-usage.md` lists what the reference modpack uses.

The file `openspec/changes/modded-gameplay-parity/tasks.md` names the task of each planned item.

## Worked example

[`ironpumpkin-pack-test`](https://github.com/EdenNetworkItalia/ironpumpkin-pack-test) is a pack with one ported mod: WITS (What Is This Structure) by TelepathicGrunt. This guide refers to it where a page needs a real mod.
