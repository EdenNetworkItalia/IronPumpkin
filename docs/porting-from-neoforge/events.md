# Porting events from NeoForge

A NeoForge mod listens to events on two buses. The mod bus carries the lifecycle and registration events. The game bus, `NeoForge.EVENT_BUS`, carries the game events. A listener is a method with `@SubscribeEvent`, or a call to `IEventBus#addListener`. It has a priority and a `receiveCanceled` flag. A listener can change an event and cancel it.

In IronPumpkin, a game event is a Pumpkin event with the NeoForge fire site, fields and cancel rule. Many have the NeoForge name. A mod registers a handler for an event struct with `ModInit::register_event` in `NativeMod::init`. The mod bus events are `NativeMod` methods. See [Lifecycle](./lifecycle.md).

---

## Key Differences

| Feature | NeoForge | IronPumpkin |
| :--- | :--- | :--- |
| **Game bus** | `NeoForge.EVENT_BUS` | The one Pumpkin dispatch. Every mod shares it. |
| **Mod bus** | `IEventBus modBus` | `NativeMod` methods. See [Lifecycle](./lifecycle.md). |
| **Listener** | A method with `@SubscribeEvent`, or `addListener(..)` | A type that implements `EventHandler<E>`, registered with `ModInit::register_event` |
| **Event type** | A class | A struct that implements `Payload` |
| **Priority** | `EventPriority.HIGHEST` to `LOWEST` | `EventPriority::Highest` to `Lowest`. The caller always passes one. |
| **Order** | By priority, then by registration order | Blocking handlers by priority, then non-blocking handlers by priority. Registration order inside one priority. |
| **Change an event** | Every listener can | A blocking handler: `handle_blocking` gets `&mut E` |
| **Observe an event** | Any listener | A non-blocking handler: `handle` gets `&E` and runs after every blocking handler |
| **Cancel** | `ICancellableEvent#setCanceled(true)` | `Cancellable::set_cancelled(true)` on an event that is cancellable |
| **Receive canceled** | `receiveCanceled = true` | The `receive_canceled` argument |
| **Listener on a parent class** | A listener for the parent type gets the subclasses | `ModInit::register_parent_event` with a `ParentEventHandler`. The handler gets a `dyn Payload` and downcasts it. |
| **Result** | `setResult(..)` on some events | Planned |
| **Post an event** | `IEventBus#post(event)` | `server.plugin_manager.fire_blocking(server, &mut event)`, or `fire(..).await` in async code. A mod defines its own event type with `impl Payload`, and a handler of another mod receives it. |
| **Scan for listeners** | `IEventBus#register(Object)`, `@EventBusSubscriber(value, modid)` | Not supported. Rust has no annotation scan: call `ModInit::register_event` for each handler. The mod id is the id of the `NativeMod`. A client-dist handler has no server counterpart. |
| **Unregister** | `IEventBus#unregister` | Not supported. A handler lives as long as the server. |

---

## Code Comparison: cancel a chat message and observe the rest

### 1. NeoForge implementation (Java)

```java
@Mod(HelloMod.MOD_ID)
public final class HelloMod {
    public static final String MOD_ID = "hello_mod";

    public HelloMod(IEventBus modBus) {
        NeoForge.EVENT_BUS.register(HelloMod.class);
    }

    @SubscribeEvent(priority = EventPriority.HIGH)
    public static void blockSpam(ServerChatEvent event) {
        if (event.getRawText().equals("spam")) {
            event.setCanceled(true);
        }
    }

    @SubscribeEvent(priority = EventPriority.LOWEST, receiveCanceled = true)
    public static void audit(ServerChatEvent event) {
        LOGGER.info("[{}] {}: {} (canceled: {})",
                MOD_ID, event.getUsername(), event.getRawText(), event.isCanceled());
    }

    @SubscribeEvent
    public static void onTick(ServerTickEvent.Post event) {
        // Runs at the end of every server tick.
    }
}
```

### 2. IronPumpkin implementation (Rust)

The snippet is a doc-test of `ironpumpkin-mods`.

```rust
use std::sync::Arc;

use ironpumpkin_mods::{
    ModInit, NativeMod,
    event::{
        BoxFuture, Cancellable, EventHandler, EventPriority, player::PlayerChatEvent,
        server::ServerTickEndEvent,
    },
    register_mod,
    server::Server,
    tracing::info,
};

const MOD_ID: &str = "hello_mod";

/// Cancels a chat message. A blocking handler gets the event by mutable reference.
struct BlockSpam;

impl EventHandler<PlayerChatEvent> for BlockSpam {
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PlayerChatEvent,
    ) -> BoxFuture<'a, ()> {
        if event.raw_text == "spam" {
            event.set_cancelled(true);
        }
        Box::pin(async {})
    }
}

/// Logs every message, also a cancelled one. It is registered with `receive_canceled`.
struct Audit;

impl EventHandler<PlayerChatEvent> for Audit {
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PlayerChatEvent,
    ) -> BoxFuture<'a, ()> {
        info!(
            "[{MOD_ID}] {}: {} (canceled: {})",
            event.username(),
            event.raw_text,
            event.cancelled()
        );
        Box::pin(async {})
    }
}

/// Reads the tick. A non-blocking handler gets the event by shared reference.
struct EveryMinute;

impl EventHandler<ServerTickEndEvent> for EveryMinute {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a ServerTickEndEvent,
    ) -> BoxFuture<'a, ()> {
        if event.tick % 1200 == 0 {
            info!("[{MOD_ID}] tick {}", event.tick);
        }
        Box::pin(async {})
    }
}

struct HelloMod;

impl NativeMod for HelloMod {
    fn id(&self) -> &'static str {
        MOD_ID
    }

    fn display_name(&self) -> &'static str {
        "Hello Mod"
    }

    fn version(&self) -> &'static str {
        "1.0.0"
    }

    fn init(&self, cx: &mut ModInit) {
        // Arguments: the handler, the priority, `blocking` and `receive_canceled`.
        cx.register_event::<PlayerChatEvent, _>(
            Arc::new(BlockSpam),
            EventPriority::High,
            true,
            false,
        );
        cx.register_event::<PlayerChatEvent, _>(
            Arc::new(Audit),
            EventPriority::Lowest,
            true,
            true,
        );
        cx.register_event::<ServerTickEndEvent, _>(
            Arc::new(EveryMinute),
            EventPriority::Normal,
            false,
            false,
        );
    }
}

register_mod!(HelloMod);
```

The mapping from the Java code to the Rust code:

| Java | Rust |
| :--- | :--- |
| `@SubscribeEvent` on a method | A type that implements `EventHandler<E>`, and a `register_event` call |
| `NeoForge.EVENT_BUS.register(HelloMod.class)` | Nothing. Rust has no annotation scan: list each handler in `init`. |
| `priority = EventPriority.HIGH` | `EventPriority::High` |
| `receiveCanceled = true` | `receive_canceled = true` |
| A listener that changes or cancels the event | `blocking = true` and `handle_blocking` |
| A listener that only reads the event | `blocking = false` and `handle` |
| `event.setCanceled(true)` | `event.set_cancelled(true)`. Import the `Cancellable` trait. |
| `event.isCanceled()` | `event.cancelled()` |
| `event.getRawText()` | The field `event.raw_text` |
| `event.getUsername()` | `event.username()` |
| `ServerTickEvent.Post` | `ServerTickEndEvent` |

---

## The order of the handlers

The dispatch calls the handlers of an event in this order:

1. The blocking handlers, from `Highest` to `Lowest`.
2. The non-blocking handlers, from `Highest` to `Lowest`.

Inside one priority, the order is the registration order. The server applies the registrations of a mod when its `init` returns. So the mods in load order come first, and the calls in `init` come next. See [Lifecycle](./lifecycle.md).

A handler for a parent event runs after the handlers of the event itself, inside the same priority.

A handler that did not set `receive_canceled` does not run once an earlier handler cancelled the event. This rule holds for blocking and non-blocking handlers. `ModInit::register_event` takes the flag. A Wasm plugin that registers through `Context::register_event` always receives cancelled events.

The server acts on the fields as the last blocking handler left them.

## Blocking and non-blocking handlers

The `blocking` argument of `register_event` decides which method the server calls. A blocking handler gets `handle_blocking`. A non-blocking handler gets `handle`. The other method keeps its empty default, so a handler that implements the wrong method never runs.

A NeoForge listener can change the event. Port it with `blocking = true`. Use `blocking = false` only to read the final state, because the non-blocking handlers run after all blocking handlers.

A handler is synchronous inside the async server. The future that it returns runs to the end before the next handler starts. A handler that needs a world call blocks on that call. The documentation of `ModInit::register_event` shows how.

A handler must not hold a lock of its own state while it fires another event.

## World changes from a task or a thread

A NeoForge mod hands work from its own thread to the server thread with `server.execute(task)`. IronPumpkin has no server thread: a tick runs on several threads, and a tick and a command never run at the same time. World changes of a mod need the same protection. A change from a task that the mod started with `tokio::spawn`, or from its own thread, runs beside the tick. Then two actors can use one block or one item at the same moment.

Run such a change between two ticks with `Server::run_between_ticks`. It waits for the end of the current tick and holds the next tick, the commands and the chunk unloads back until the closure returns. As on NeoForge, a call that a handler, a command or a payload handler itself makes runs at once, as a part of the tick that waits for it. A task that the handler starts does not belong to the handler: its call waits for the end of the tick.

```rust
use std::sync::Arc;

use ironpumpkin_mods::{
    math::position::BlockPos,
    pumpkin_data::Block,
    pumpkin_world::world::BlockFlags,
    server::{Server, TickWaitError},
    world::World,
};

/// Runs in a task of the mod, after a slow lookup.
async fn on_lookup_done(
    server: Arc<Server>,
    world: Arc<World>,
    pos: BlockPos,
) -> Result<(), TickWaitError> {
    server
        .run_between_ticks(|| {
            // Read the world again here: it changed during the lookup.
            if world.get_block(&pos) == &Block::SPONGE {
                world.set_block_state(&pos, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
            }
        })
        .await
}
```

- Keep the closure short, because the next tick waits for it. Do the slow work, such as a file, the network or a database, before the call.
- On a thread that may block, use `Server::run_between_ticks_blocking(task)`.
- Do not make the call with a lock that other code of the mod needs inside a tick, such as a handler or the behaviour of a block. Do not wait in a handler for a task that makes the call. In both cases the tick and the call wait for each other, and a NeoForge server stops for good. IronPumpkin ends the wait of the call when the tick or the command is in one handler of a mod for 30 seconds: the call returns a `TickWaitError`, the closure does not run, and the log has an error with the place of the call. So a handler must not work for that long. Behind any other slow work, such as a large command, the call waits until the work ends.
- Code that already runs inside a tick needs no call: event handlers of the server ticks and of the world, block, item and entity code, the handlers on `HandlerThread::Main` and the closures of `PayloadContext::enqueue_work`. A call from there runs the closure at once. `Server::is_inside_tick` tells which case applies.

A Wasm plugin has no call for this. The tasks of `schedule_delayed_task` and `schedule_repeating_task` start on a tick and then run beside it. Change the world of a Wasm plugin in a blocking event handler, for example of `LevelTickEventPost`, and let the task only prepare the data. A command that a plugin dispatches, a data pack function and a data pack change run between two ticks. When a handler or a command of the plugin makes the call, they run at once, as a part of the tick that waits for it.

A task of a Wasm plugin that still moves an item follows these rules, because a hopper or a player can take the item between two calls:

- Take the item with the function that removes and returns the stack: `remove-stack` of a container, `remove-item` of an inventory, or `take-item-entity` of the interface `neoforge-events` for an item on the ground (`Entity::take_item_entity` in the SDK). Do not write back a stack that the task read before.
- `set-block-entity-nbt` returns an error when an item moved since the same guest call read the data with `get-block-entity-nbt`. Read the data again, then repeat the change.
- `take-item-entity` returns none when a player, a mob, a hopper or another task took the item entity before. After a partial pickup it returns the rest. Do not read the stack of an item entity and then call `remove`: a hopper can take a part between the two calls.

A save never runs inside a tick, a handler or a command, because an item can be between two places there. `Server::save_all` from such a place returns an error at once, and the save runs at the end of the tick.

`Server::unload_world` from a tick, a handler or a closure of `run_between_ticks` returns an error at once too, and the world stays open. To close a world from a handler, start a task that calls `unload_world`, and do not wait for this task in the handler. Move the players out of the world first.

## The events with NeoForge semantics

The table lists the events that have the NeoForge fire site, fields and cancel rule today. The paths are inside `ironpumpkin_mods::event`. The documentation comment of each event names the NeoForge class and the fire site.

| NeoForge event | IronPumpkin event | Notes |
| :--- | :--- | :--- |
| `RegisterEvent` | `registries::RegisterEvent` | Once for `minecraft:attribute`, `minecraft:data_component_type`, `minecraft:sound_event`, `minecraft:mob_effect`, `minecraft:block`, `minecraft:entity_type` and `minecraft:item`, in that order, after the last `init` and before `common_setup`. Register content with `content::RegisterEventExt`. See [Registration](./registration.md). |
| `ServerAboutToStartEvent` | `server::ServerAboutToStartEvent` | After the synced configs load and the content freeze, before the worlds load. Only native mods get it. The datapack recipes and tags are not loaded yet. See [Lifecycle](./lifecycle.md). |
| `ServerStartingEvent` | `server::ServerStartingEvent` | After the worlds load, before the first tick and the first connection |
| `ServerStartedEvent` | `server::ServerLoadEvent` | Before the first tick |
| `ServerStoppingEvent` | `server::ServerStoppingEvent` | After the ticker thread exits (no time limit), before the server saves the players and the worlds |
| `ServerStoppedEvent` | `server::ServerStoppedEvent` | After the save. Only native mods get it. |
| `ServerTickEvent.Pre` and `Post` | `server::ServerTickStartEvent` and `ServerTickEndEvent` | `has_time()` works as `hasTime` |
| `LevelTickEvent.Pre` and `Post` | `world::LevelTickEventPre` and `LevelTickEventPost` | Once for each world and tick, also while the game is frozen. In a normal tick the worlds tick in parallel, so handlers of two worlds can run at the same time. |
| `VanillaGameEvent` | `world::GenericGameEvent` | Fires from `World::emit_game_event_with_context`, the one emit path of the vanilla game events. Pumpkin emits 38 of the 61 vanilla game events. It never emits `bounce`, `container_close`, `drink`, `entity_die`, `entity_mount`, `entity_dismount`, `hit_ground`, `lightning_strike` and `resonate_1` to `resonate_15`. `world` and `cause` are fields, and `event_key()` and `position()` are getters, as `NeoForge` has no setter. A cancel posts the event to no vanilla listener. The Wasm record has the key, the position and the cancel only. |
| `PlayLevelSoundEvent` | `world::PlayLevelSoundEvent` | Concrete parent: a `ParentEventHandler` gets the two events below. |
| `PlayLevelSoundEvent.AtPosition` | `world::PlayLevelSoundEventAtPosition` | Fires in `World::play_seeded_sound`, which every `World::play_*` sound call uses. `sound`, `source`, `new_volume`, `new_pitch` and the cancel are settable. A cancel, or a `sound` of `None`, sends nothing. The range is the fixed range of the sound, or 16 blocks times a volume above 1, measured as a distance. A sound for one player (`Player::play_sound`), the `/playsound` command and the Bedrock level sound do not fire it, as in vanilla. |
| `PlayLevelSoundEvent.AtEntity` | `world::PlayLevelSoundEventAtEntity` | Fires in `World::play_seeded_sound_at_entity`. The fields and the rules are those of `AtPosition`, with the `entity`. Shears, the goat horn, the trident, dye, frogs and allays use it. The v0.2 calls `world.play-sound` and `world.play-custom-sound` play the sound after the guest call returns, so a Wasm handler of the event can run. |
| `ServerChatEvent` | `player::PlayerChatEvent` | A cancel sends the message to nobody. `message` is plain text. `raw_text` is filled only when a chat handler was registered when the event is created. |
| `StatAwardEvent` | `player::PlayerStatisticIncrementEvent` | Fires on an increment and on `set_stat`, also for a reset to 0. `value` is the new total. `category`, `stat` and `value` are settable. A cancel stores nothing. See the contract note below the table. |
| `AnvilUpdateEvent` | `inventory::PrepareAnvilEvent` | Fires on every result update, outside the screen-handler lock. `output`, `repair_cost` and `material_cost` are settable. A cancel clears the output and the cost. The result applies only if the inputs did not change meanwhile. |
| `GrindstoneEvent.OnPlaceItem` | `inventory::PrepareGrindstoneEvent` | Fires on every result update, outside the screen-handler lock. `result_item` is the vanilla result. `output` and `xp` are settable, and `xp` applies when it is 0 or more. A cancel clears the result. |
| `GrindstoneEvent.OnTakeItem` | `inventory::GrindstoneEventOnTakeItem` | Fires on every take of the result, outside the screen-handler lock. `xp` is settable. `new_top` and `new_bottom` are the inputs after the take, with or without a cancel, and are empty by default. `pos` is the grindstone. The inputs and the result are in no slot while the handlers run, and the player gets the result after them. A cancel gives no experience and no sound. In NeoForge the inputs stay in the grindstone after a cancel, and the two new inputs have no effect then. Here the inputs are used up, so a handler that cancels sets what stays. The original inputs together with the result are a copy: that is the decision of the handler. |
| `PotionBrewEvent.Pre` | `inventory::BrewEvent` | A cancel skips the vanilla brewing. It takes `stacks` only if the stand inventory did not change meanwhile. |
| `PotionBrewEvent.Post` | `inventory::PotionBrewEventPost` | Fires after the stand brewed the bottles and before it consumes the ingredient. It also fires after a cancelled `PotionBrewEvent.Pre`. `stacks` is a copy of the stand inventory. The stand takes changed `stacks` only if its inventory did not change meanwhile. Cannot be cancelled. Only native mods get it. |
| `EnchantmentLevelSetEvent` | `enchantment::PrepareItemEnchantEvent` | One event for the three rows of the table. `pos` is the open container. `original_level_requirements()` returns the vanilla levels. |
| `PlayerEnchantItemEvent` | `enchantment::PlayerEnchantItemEvent` | Fires after the player paid the levels and the lapis lazuli. NeoForge fires it before it consumes the lapis lazuli. The table writes `enchanted_item` back. Cannot be cancelled. |

No event of the table fires under the screen-handler lock. The anvil, grindstone, enchanting and trade events fire outside it, so a handler can close the screen or lock a screen handler. For the events that compute a result (anvil, grindstone and enchanting), the server applies the result only if the inputs did not change while the event fired.

The contract of `StatAwardEvent`: `value` is the new total, and the server stores it in the statistic that `category` and `stat` name. `amount` is the change, that is the new total minus the total before the event. A handler that changes only `amount` has no effect, because `value` wins. To change the result, set `value`.

[`mapping-table.md`](../neoforge-inventory/mapping-table.md) lists the Pumpkin event for every other NeoForge event, with a status. The living entity events are in [the living section](#the-living-entity-events). The entity, mob and spawn events are in [their section](#the-entity-mob-and-spawn-events).

## The item, enchantment and brewing events

These events fire when the server reads the attribute modifiers or the enchantments of an item stack, when a player clicks a slot with a carried item, when the loot of a block or an entity reads an enchantment level, and when a player takes a brewed potion. They are in `ironpumpkin_mods::event::inventory` and `ironpumpkin_mods::event::enchantment`.

| NeoForge event | IronPumpkin event | Notes |
| :--- | :--- | :--- |
| `ItemAttributeModifierEvent` | `inventory::ItemAttributeModifierEvent` | Fires on each read of `ItemStack::get_attribute_modifiers`: the attributes of the equipment of a living entity, the attack speed of a player attack and the spear. `modifiers` is settable. `add_modifier`, `remove_modifier`, `replace_modifier`, `remove_if`, `remove_all_modifiers_for` and `clear_modifiers` work as in NeoForge. A modifier is identified by its attribute and its id. |
| `GetEnchantmentLevelEvent` | `enchantment::GetEnchantmentLevelEvent` | Fires on each read of `ItemStack::get_enchantment_level` (`target_enchant` is set) and `ItemStack::get_all_enchantments` (`target_enchant` is `None`). `enchantments` is settable. The stack keeps its component: `get_tag_enchantment_level` reads it. A lookup inside a handler returns the levels before the event. There is no `lookup` and no `getHolder`. |
| `EnchantedBlockLootEvent` | `enchantment::EnchantedBlockLootEvent` | Fires when the loot of a block reads the enchantment level of the tool (`apply_bonus`, `table_bonus`). `enchantment_level` is settable. A negative level is ignored. |
| `EnchantedEntityLootEvent` | `enchantment::EnchantedEntityLootEvent` | Fires when the loot of a killed living entity reads the level of the attacker (`enchanted_count_increase`, `random_chance_with_enchanted_bonus`). `enchantment_level` is settable. A negative level is ignored. It also fires for the looting level of the attacker when the entity drops its equipment. |
| `ItemStackedOnOtherEvent` | `inventory::ItemStackedOnOtherEvent` | Fires on a pickup click and on the end of a drag over one slot, outside the screen-handler lock, before the bundle logic. `carried_item` and `stacked_on_item` are settable. A cancel with `cancellation_result` true (the default) ends the click. A cancel with false runs the click without the bundle logic. `slot` is the slot index. A quick move fires nothing. |
| `PlayerBrewedPotionEvent` | `inventory::PlayerBrewedPotionEvent` | Fires when a player takes a potion out of a brewing stand, also by a shift-click, at the end of the click and before the advancement trigger. `stack` is a copy: a change does nothing. |

The reads of the item stack are on the hot path of the server. Before the first handler of `GetEnchantmentLevelEvent` or `ItemAttributeModifierEvent` registers, a read costs one atomic load and builds nothing. After that, the read fires the event only while a handler listens, and allocates nothing otherwise. One read fires the handlers of every server of the process, because an item stack has no server. A game process runs one server, so this matters only for tests that start several servers in one process.

## The player events

The package `event.entity.player` maps to `ironpumpkin_mods::event::player`. A nested class takes its parent name as a prefix: `PlayerEvent.BreakSpeed` is `PlayerEventBreakSpeed`, `PlayerXpEvent.PickupXp` is `PlayerXpEventPickupXp`. Where Pumpkin already had an event at the fire site, the NeoForge event maps to it: `PlayerRespawnPositionEvent` is `PlayerSpawnLocationEvent`, `PlayerSwitchHotbarSlotEvent.Pre` is `PlayerItemHeldEvent`. `mapping-table.md` names the Rust type of each row.

| NeoForge event | IronPumpkin event | Notes |
| :--- | :--- | :--- |
| `PlayerEvent.BreakSpeed` | `PlayerEventBreakSpeed` | Fires on every mining step. `new_speed` is settable. A cancel makes the block unbreakable for that step. |
| `PlayerEvent.HarvestCheck` | `PlayerEventHarvestCheck` | `can_harvest` is settable. It decides the mining speed and the drops. |
| `CriticalHitEvent` and `SweepAttackEvent` | the same names | `critical_hit`, `damage_multiplier`, `disable_sweep` and `sweeping` are settable. A cancelled sweep event keeps the value of `sweeping`. |
| `ArrowNockEvent` and `ArrowLooseEvent` | the same names | A cancel or a set `action` stops the draw. `charge` is settable, and a cancel shoots nothing. |
| `ItemEntityPickupEvent.Pre` and `Post` | `ItemEntityPickupEventPre` and `ItemEntityPickupEventPost` | `can_pickup` is a `TriState`: `False` refuses, `True` ignores the pickup delay. |
| `PlayerXpEvent.PickupXp` | `PlayerXpEventPickupXp` | A cancel leaves the orb. |
| `PlayerEvent.NameFormat` and `TabListNameFormat` | `PlayerEventNameFormat` and `PlayerEventTabListNameFormat` | Fire only when no name was set with `set_display_name` or `set_tab_list_name`. The display name is not cached: the event fires on every read. |
| `PlayerRespawnPositionEvent` | `PlayerSpawnLocationEvent` | Position, rotation, dimension and `copy_original_spawn_position` are settable. |
| `AnvilCraftEvent.Pre` and `Post` | `AnvilCraftEventPre` and `AnvilCraftEventPost` | Fire outside the screen-handler lock. The inputs and the output are in no slot while the handlers of the Pre event run: read them from the event. The player gets the output after the event, with or without a cancel. A cancel of the Pre event skips the end of the take, as in NeoForge: no levels, no damage of the anvil and no Post event. In NeoForge the inputs stay in the anvil after a cancel. Here they are used up, and a handler that cancels sets what stays with `new_left` and `new_right`, which are empty by default and have no effect without a cancel. The original inputs together with the output are a copy: that is the decision of the handler. A handler that closes the anvil does not stop the take: the player gets the output and what the handler put back. When the player leaves the server during the event and no handler cancels, the take is undone: the inputs fall to the ground, with no output, no levels and no Post event. |
| `TradeWithVillagerEvent` | the same name | Fires outside the screen-handler lock, for a villager and for a wandering trader. A villager sends the refreshed offers from its next tick, as vanilla does. |
| `PlayerInteractEvent.LeftClickBlock` | `PlayerInteractEvent` with the action left click block | Fires for the start, the stop and the abort of a dig (`left_click_action`), not on the arm swing, with `face` and the main `hand`. `use_block` set to `False` skips the block attack at the start. A cancel stops the action and sends the block back to the client. |
| `PlayerInteractEvent.RightClickBlock` | `PlayerInteractEvent` with the action right click block | Fires before the use phases with `hand`, `face`, `hit_vector` and `item_stack()`. `use_block` and `use_item` are `TriState`s: `False` skips the block use or both item phases, `True` uses the block also while sneaking or the item also with an empty hand. A cancel ends the use with `cancellation_result`: `Success` swings the arm for the other players, `SuccessServer` for every player. |
| `PlayerInteractEvent.RightClickItem` | `PlayerInteractEvent` with the action right click air | Fires before every item use with a non-empty hand, whatever the player looks at, but not while the item is on cooldown. A cancel skips the use and ends it with `cancellation_result`. |
| `UseItemOnBlockEvent` | the same name | Fires once per phase that runs (`phase`: `ItemBeforeBlock`, `Block`, `ItemAfterBlock`). A cancel skips the phase and gives `cancellation_result`, `TryWithEmptyHand` by default. |
| `PlayerContainerEvent` | `PlayerContainerEvent` | A concrete parent: register a `ParentEventHandler` with `register_parent_event` to get `InventoryOpenEvent` and `InventoryCloseEvent`. `InventoryCloseEvent` fires after the screen gave its items back and the player has its own screen open, so a handler can open another screen. |
| `CanContinueSleepingEvent` | `living::CanContinueSleepingEvent` | Fires each tick that a player sleeps in a bed block (the problem is `OTHER_PROBLEM` when the bed rule of the level does not allow sleep, as at day), and from the living tick when the bed is gone, also for a villager. `may_continue_sleeping` is settable: false wakes the entity. `problem` carries the message only. |
| `PlayerEvent.Clone` | `PlayerEventClone` | Fires on each respawn after a death (`was_death` true), after the respawn reset and before `PlayerRespawnEvent`, and when a player leaves the End through the exit portal (`was_death` false). The End exit fires the event at the portal, before the credits and the teleport, and fires no `PlayerRespawnEvent` and no respawn position event: it does not go through the respawn code, where NeoForge fires the three events after the credits. Pumpkin keeps the one `Player` across a respawn, so `original` is `player`, and it is the new player: experience, inventory, health and food are reset, and what a handler writes to it stays. Read the old state from `original_state` of the event: the experience level, progress and total and the inventory stacks from before the reset (a Wasm v0.2 plugin reads them with `EventRef::original_state`) and, for a native mod, the attachments that the death dropped (`ironpumpkin_mods::attachments::dropped_data`). The death without `keepInventory` drops every inventory slot (main inventory, armor, off hand, body and saddle) with no chance, and destroys the stacks with the vanishing curse, as `Player.dropEquipment` does. The respawn reset then finds nothing to clear, so `original_state` lists no stack after such a death: a mod that wants the stacks that the death dropped reads the item entities, not the snapshot. With `keepInventory` on, the death drops nothing, the respawn reset keeps the inventory, and `original_state` lists its non-empty stacks. The attachment copy runs before the handlers of the event, so a handler of any priority sees the player after the copy. The equipment of the player is sent and fires `LivingEquipmentChangeEvent` again at the next tick. |
| `PlayerEvent.PlayerRespawnEvent` | `PlayerRespawnEvent` | Fires as the last step of `respawn_player`, after the respawn position event, `PlayerEventClone`, the teleport request and the world info, as `PlayerList.respawn` does, so what a handler writes to the player (health, position, experience, items) stays. A plugin written for Pumpkin before this API read the player earlier, before the reset: now it reads the player after the reset, with an empty inventory (unless `keepInventory` is on), experience 0 and the respawn position. A plugin that needs the old state reads `original_state` of `PlayerEventClone`. |
| `AdvancementEvent.AdvancementProgressEvent` | `AdvancementEventAdvancementProgressEvent` | Fires for each criterion that is granted or revoked, after the advancement lock of the player dropped and before the completion event and the rewards of a grant. `advancement_progress` is a copy of the progress after the change. `progress_type` is `Grant` or `Revoke`. A mod that grants or revokes through `PlayerAdvancement` calls `finish_award` or `finish_progress` after it released the lock. |
| `PlayerNegotiationEvent` | `PlayerNegotiationEvent` (`api::events::network`) | Fires once for each Java connection when the configuration phase starts, before `RegisterConfigurationTasksEvent`. `enqueue_work` runs a blocking closure and `enqueue_future` runs a future; the login waits for all of it, through a configuration task of type `ironpumpkin:player_negotiation`. The wait does not block the server. The wait ends when the client closes or resets the connection. After 30 s (the handshake idle timeout) the server kicks the client, so work that never ends cannot hold the connection; the client gets no packet while it waits and times out after the same 30 s. A panic of the work is logged with the player name and the login goes on. NeoForge 26.4 declares the event but never posts it, so a mod that listens works only on IronPumpkin. A Wasm plugin sees the name and the UUID and cannot enqueue work. |

`PlayerEvent` and the other abstract classes have no struct, as NeoForge rejects a listener on an abstract event. `PermissionsChangedEvent` is in [the server section](#the-server-data-pack-and-command-events).

## The level and block events

The packages `event.level`, `event.level.block` and `event.tick` map to Pumpkin events. Where Pumpkin already had an event at the fire site, the NeoForge event maps to it and has the NeoForge fields: `BreakBlockEvent` is `block::BlockBreakEvent`, `BlockEvent.EntityPlaceEvent` is `block::BlockPlaceEvent`. The other events are in `ironpumpkin_mods::event::level` with the NeoForge name and the parent prefix: `PistonEvent.Post` is `PistonEventPost`. `mapping-table.md` names the Rust type of each row.

| NeoForge event | IronPumpkin event | Notes |
| :--- | :--- | :--- |
| `BreakBlockEvent` | `block::BlockBreakEvent` | Has `player`, `state` and `block_position`. `exp` and `drop` are settable. A cancel keeps the block, and the client gets it back. It also fires without a player where NeoForge posts nothing: for a block that loses its support, a piston that breaks a block, a bed or a respawn anchor that explodes, a hatched egg, a sheep that eats grass, and a machine or a mob that calls `World::destroy_block` without a player owner. A break by a machine, which a `FakePlayer` does in NeoForge, has `player == None`. A port that expects `getPlayer` to be non-null checks `player` first. |
| `BlockEvent.EntityPlaceEvent` | `block::BlockPlaceEvent` for a player, `level::BlockEventEntityPlaceEvent` for an enderman | Fire before the block changes, with `placed_state` and `replaced_state`. A cancel places nothing. Register both to see every placement. NeoForge also posts it for an item use that changes a block (fire from a flint and steel or a fire charge, an axe, hoe or shovel transform, bone meal, a shears trim); IronPumpkin fires it for block items only. |
| `BlockEvent.EntityMultiPlaceEvent` | `block::BlockMultiPlaceEvent` | Fires after `BlockPlaceEvent` for a bed, a door, a tall plant or a small dripleaf. A cancel of either event places no block. |
| `BlockEvent.BlockToolModificationEvent` | `level::BlockEventBlockToolModificationEvent` | Fires for a fire starter and for shears, as in NeoForge 26.4. Axes, hoes and shovels fire nothing. `final_state` is settable, and `None` is no change. |
| `CropGrowEvent.Pre`, `CropGrowEvent.Post`, `NoteBlockEvent.Change`, `PistonEvent.Post`, `CreateFluidSourceEvent` | `level::CropGrowEventPre`, `CropGrowEventPost`, `NoteBlockEventChange`, `PistonEventPost`, `CreateFluidSourceEvent` | `note` and `can_convert` are settable. A cancel of the note change keeps the note. Both crop events fire for the crops, the stem, the sweet berry bush, sugar cane, the nether wart, the growing plant heads, cactus, bamboo, the chorus flower and cocoa. `CropGrowEventPre` fires before the growth roll and has a settable `result`: `Grow` grows without the roll, `DoNotGrow` skips the growth, `Default` keeps the roll. `block::BlockGrowEvent` is a separate event: it fires only for the crops of `CropBlockBase`, after a successful roll, and a cancel stops the growth. |
| `BlockEvent.FarmlandTrampleEvent` | `level::BlockEventFarmlandTrampleEvent` | Fires when a living entity falls on farmland and the vanilla rules allow the trample: a random roll below the fall distance minus 0.5, the spawn protection for a player or `EntityMobGriefingEvent` for a mob, and a size above 0.512. A cancel keeps the farmland. After it, `entity::EntityChangeBlockEvent` fires, and a cancel of that event keeps the farmland too. |
| `ExplosionEvent.Start` | `level::ExplosionEventStart` | Fires for every explosion. A cancel stops the explosion. |
| `ExplosionEvent.Detonate`, `ExplosionKnockbackEvent` | `level::ExplosionEventDetonate`, `ExplosionKnockbackEvent` | The lists of blocks and entities and the knockback are settable. The knockback already has the factor `1 - explosion_knockback_resistance` of the entity. |
| `ChunkEvent.Load`, `ChunkEvent.Unload` | `world::ChunkLoad`, `world::ChunkUnloadEvent` | Fire in the world tick after the change. A cancel has no effect. `is_new_chunk` is `true` when the chunk generation made the chunk full for this load, and `false` for a chunk read from disk or kept in memory. The v0.2 record has no such field. |
| `ChunkWatchEvent.UnWatch` | `level::ChunkWatchEventUnWatch` | Once per chunk, also when the player changes world or leaves. |
| `GameRuleChangedEvent`, `LevelEvent.PotentialSpawns` | `level::GameRuleChangedEvent`, `LevelEventPotentialSpawns` | `GameRuleChangedEvent` has `world`, the world whose rule changed, and none for a rule of the server (the `/gamerule` command). `spawns` is settable. A new entry is a `&'static Spawner`, for example a `static` of the mod. A cancel spawns nothing. |
| `LevelEvent.CreateSpawnPosition` | `level::LevelEventCreateSpawnPosition` | Fires once, at the first start of a world, for the overworld after its `WorldLoadEvent` and before the vanilla spawn search. Set the spawn in `world.level_info` and cancel the event to keep it. Without a cancel, the search replaces the spawn X and Z. Only a native mod gets it: the Wasm plugins load after the worlds. |
| `EntityTickEvent.Pre` and `Post`, `PlayerTickEvent.Pre` and `Post` | `level::EntityTickEventPre`, `EntityTickEventPost`, `PlayerTickEventPre`, `PlayerTickEventPost` | Fire for each entity and player in each tick, in parallel. A cancel of `EntityTickEventPre` skips the tick and `EntityTickEventPost`, but not the despawn check of a mob: it runs before the event, as in NeoForge. A player fires the player tick events only. The server ticks every player before the other entities of the world; vanilla ticks a player in the entity list and runs `doTick` after all levels. Keep these handlers short. |

v0.2 Wasm plugins get these events, `UseItemOnBlockEvent` and the new fields of `PlayerInteractEvent` through the same dispatch as native mods. The WIT records are in `event.wit` and `neoforge-events.wit` of `crates/pumpkin-plugin-wit/v0.2`, with block states as state ids. A v0.2 handler of a `neoforge-events.wit` event writes back only the fields that NeoForge can set. The Pumpkin events of `event.wit` keep their upstream write-back, such as the block and the position. The data that IronPumpkin adds to five of them is in the `details` functions of `neoforge-events.wit`. A new entry in `spawns` names its entity type. An entry with an unknown type, a minimum count below 1, a maximum below the minimum or a maximum above the mob cap of the category is dropped. A Wasm listener of a tick event costs a guest call per entity or player and tick, about 9.3 µs each for one caller. The entities tick in parallel and queue on the one store of the plugin. Keep Wasm tick handlers for small worlds, or port the logic to a native mod.

These rows stay planned: `ChunkDataEvent.Load` and `Save` (the chunk I/O runs in `pumpkin-world`), `AlterGroundEvent` and `ChunkTicketLevelUpdatedEvent` (engine extension points of M5). The mapping table gives the reasons.

## The server, data pack and command events

These events of the root `event` package fire after the server loads or reloads its data packs, around the op list and the command dispatcher, and at shutdown. They are in `ironpumpkin_mods::event::server`, except `PermissionsChangedEvent` (`player`) and `AddPackFindersEvent` (`registration`).

| NeoForge event | IronPumpkin event | Notes |
| :--- | :--- | :--- |
| `CommandEvent` | `server::CommandEvent` | Fires for each command that a sender performs: a player, the console, a command block, a sign. A command of a function does not fire it. It fires after the slash is removed and before the parse, so `command` is the input of the parse. Pumpkin has no parse result that a handler can keep: set `command` to replace the parse result, and the dispatcher parses the new command. `source` is the sender. A cancel stops the command. With `exception` set, a cancel also sends the message to the sender as a failure and logs it. |
| `PermissionsChangedEvent` | `player::PermissionsChangedEvent` | Fires on `/op`, `/deop`, the op calls of the Wasm plugins and the operator methods of the server management protocol, for an online player and only when the level changes. `old_level` is the level in the op list. A cancel leaves the op list as it is. The permission level call of a Wasm plugin changes the level of the player alone: it fires the event with the level of the player as `old_level`, and a cancel keeps the level. |
| `TagsUpdatedEvent.ServerDataLoad` | `server::TagsUpdatedEventServerDataLoad` | After the server loads its tags: at the start, after the worlds load, and after each reload. It has no fields. |
| `TagsUpdatedEvent` | `server::TagsUpdatedEvent` | A concrete parent that the server never fires. Register a `ParentEventHandler` with `register_parent_event` to get the subclass. |
| `OnDatapackSyncEvent` | `server::OnDatapackSyncEvent` | Fires for a joining player (`player` is set) before the data maps go out, and for all players after a reload (`player` is `None`). `relevant_players` gives the players to sync. `sendRecipes` is not supported. |
| `LootTableLoadEvent` | `server::LootTableLoadEvent` | Fires once for each loot table, at each load: the tables of the data packs of the mods and of the world, and the vanilla tables that no pack replaces, in the order of the ids. Set `table` or cancel to load an empty table. A vanilla table that a handler changes is stored as a loaded table. With no handler the event costs nothing. |
| `AddServerReloadListenersEvent` | `server::AddServerReloadListenersEvent` | Fires at each load. `add_listener` takes a key and a `ReloadListener`, and `add_dependency` orders two listeners. All listeners run after the vanilla loaders, in registration order, with the loaded packs. A cycle fails the sort and none of the listeners of that load runs. Only native mods get it. |
| `AddPackFindersEvent` | `registration::AddPackFindersEvent`, `NativeMod::add_pack_finders` | Once, after the mod lifecycle. `add_pack` adds a pack with an id and the files of `include_data_pack!`. See [Data packs](./data-packs.md). |
| `GameShuttingDownEvent` | `server::GameShuttingDownEvent` | Once, when the server stops, before `ServerStoppingEvent` and before the mods and the plugins unload. |

`PlayerCommandPreprocessEvent` and `ServerCommandEvent` of Pumpkin keep their contract and fire before `CommandEvent`: `ServerCommandEvent` for the console, and `PlayerCommandPreprocessEvent` and `PlayerCommandSendEvent` for a player. NeoForge has no event at these sites, so they do not conflict.

The next example rewrites an alias and refuses a command. It is a doc-test of `ironpumpkin-mods`.

```rust
use std::sync::Arc;

use ironpumpkin_mods::{
    ModInit, NativeMod,
    event::{
        BoxFuture, Cancellable, EventHandler, EventPriority,
        server::{AddServerReloadListenersEvent, CommandEvent, ReloadListener},
    },
    server::Server,
    tracing::info,
};

struct Commands;

impl EventHandler<CommandEvent> for Commands {
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut CommandEvent,
    ) -> BoxFuture<'a, ()> {
        if event.command == "h" {
            // Replaces the parse result: the dispatcher parses `help`.
            event.command = "help".to_owned();
        } else if event.command.starts_with("stop") {
            event.exception = Some("no stopping".to_owned());
            event.set_cancelled(true);
        }
        Box::pin(async {})
    }
}

struct Reloaded;

impl ReloadListener for Reloaded {
    fn reload(&self, _server: &Arc<Server>, packs: &[ironpumpkin_mods::pumpkin_core::data::datapack::LoadedDatapack]) {
        info!("loaded {} packs", packs.len());
    }
}

struct AddListener;

impl EventHandler<AddServerReloadListenersEvent> for AddListener {
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut AddServerReloadListenersEvent,
    ) -> BoxFuture<'a, ()> {
        // The handle returns an error for a duplicate key.
        let _ = event.add_listener("example:reloaded", Arc::new(Reloaded));
        Box::pin(async {})
    }
}

struct Example;

impl NativeMod for Example {
    fn id(&self) -> &'static str { "example" }
    fn display_name(&self) -> &'static str { "Example" }
    fn version(&self) -> &'static str { "1.0.0" }

    fn init(&self, cx: &mut ModInit) {
        cx.register_event::<CommandEvent, _>(Arc::new(Commands), EventPriority::Normal, true, false);
        cx.register_event::<AddServerReloadListenersEvent, _>(
            Arc::new(AddListener),
            EventPriority::Normal,
            true,
            false,
        );
    }
}
```

v0.2 Wasm plugins get `CommandEvent` (`command` and `exception` are settable), `PermissionsChangedEvent`, `TagsUpdatedEvent.ServerDataLoad`, `OnDatapackSyncEvent`, `LootTableLoadEvent` (a plugin can cancel, but not replace the table) and `GameShuttingDownEvent`. The first load happens before the Wasm plugins load, so a plugin sees the tags and loot table events of the reloads only. `AddServerReloadListenersEvent` and `AddPackFindersEvent` are native only: a listener and a pack are host code.

`DifficultyChangeEvent` is not in the table. NeoForge fires it only from the client level data, so a dedicated server never posts it.

## The living entity events

The package `event.entity.living` maps to Pumpkin events. Where Pumpkin already had an event at the fire site, the NeoForge event maps to it: `LivingIncomingDamageEvent` is `entity::EntityDamageEvent`, `MobEffectEvent.Added` is `entity::EntityPotionEffectEvent`. The other events are in `ironpumpkin_mods::event::living` with the NeoForge name and the parent prefix: `LivingDamageEvent.Pre` is `LivingDamageEventPre`, `LivingEvent.LivingJumpEvent` is `LivingEventLivingJumpEvent`. The `entity` of each event is the living entity, a player included. `mapping-table.md` names the Rust type of each row.

| NeoForge event | IronPumpkin event | Notes |
| :--- | :--- | :--- |
| `LivingDamageEvent.Pre` | `living::LivingDamageEventPre` | Fires after the armor, the effects and the hurt cooldown, before the absorption. `new_damage` is settable. A shield that blocks the whole damage ends the hurt before `Pre` and `Post`. `source` has the damage type, the direct and the causing entity and the position. A reduction function that a handler adds here runs for the absorption only. |
| `LivingDamageEvent.Post` | `living::LivingDamageEventPost` | Fires after the health changed, also after the death. `reductions.magic` holds the enchantments and the mob effects together, and `reductions.innate_resistance` the resistance of the entity to the damage by its own kind. |
| `LivingShieldBlockEvent` | `living::LivingShieldBlockEvent` | Fires for a damage to an entity that holds up a shield. `blocked`, `blocked_damage` and `shield_damage` are settable. The rest of a partly blocked damage goes on. |
| `LivingKnockBackEvent` | `living::LivingKnockBackEvent` | Fires before the knockback resistance, for the knockback of a damage and of a player attack. `strength`, `ratio_x` and `ratio_z` are settable. A negative or not finite strength or a ratio that is not finite keeps the values before the event. A cancel gives no knockback. |
| `LivingFallEvent` | `living::LivingFallEvent` | `distance` and `damage_multiplier` are settable. A cancel deals no fall damage. The fall distance of a player comes from its client. |
| `LivingDrownEvent` | `living::LivingDrownEvent` | Fires for players only: Pumpkin ticks the air of players only. `drowning` is `true` in the tick of the damage. A cancel deals no damage. |
| `LivingExperienceDropEvent` | `living::LivingExperienceDropEvent` | Fires when a player killed the mob. `dropped_experience` is settable. A cancel drops no experience. |
| `LivingDropsEvent` | `living::LivingDropsEvent` | Fires once per death, after the loot table, the custom death loot (the nether star of a wither), the equipment and the inventory of the mob dropped, and for a player after every inventory slot (an empty list with `keepInventory`). `drops` is a list of `ItemDrop` (a stack with a position and a velocity), not of item entities: a handler removes drops, edits them and adds new ones, and the server then spawns the item entities of the list, each with `ItemSpawnEvent` and `EntityJoinLevelEvent`. A cancel spawns nothing. The list holds only the drops of the dying entity, as `captureDrops` does in NeoForge: an item that a handler spawns while the death runs is not in it, and a death that a handler causes fires its own event with its own list. The nether star of a wither is in the list. `EntityConstructing` of a dropped item fires when the server builds the item entity, after this event and not for a drop that a handler removed or that a cancel stopped (NeoForge builds the entity first, so it fires before this event and also for those drops). `recently_hit` is true when a player hurt the entity recently. The pickup delay of a drop is not settable. The experience is `LivingExperienceDropEvent`. |
| `LivingEntityUseItemEvent.Start`, `Tick` and `Stop` | `living::LivingEntityUseItemEventStart`, `Tick` and `Stop` | `Start` fires only when no use runs. `duration` is settable on `Start` and `Tick`. A cancel of `Start` starts no use. With no remaining tick, a consumable finishes in that tick, a crossbow keeps its use and another item stops being used. A cancel of `Stop` releases nothing: a bow shoots no arrow. `LivingEntityUseItemEvent` is a concrete parent: register a `ParentEventHandler` with `register_parent_event` to get the three. `Finish` is `player::player_item_consume::PlayerItemConsumeEvent`. |
| `LivingGetProjectileEvent` | `living::LivingGetProjectileEvent` | Fires for the bows and crossbows of players and mobs. `projectile` is settable. A projectile that a handler sets is a copy: the server takes nothing from the inventory for it. |
| `LivingEvent.LivingJumpEvent` | `living::LivingEventLivingJumpEvent` | A mob fires it when it jumps. A player fires it when the movement packets show a jump: the client already moved, so a handler cannot change the jump. |
| `LivingEvent.LivingVisibilityEvent` | `living::LivingEventLivingVisibilityEvent` | `modify_visibility` multiplies `visibility_modifier`. The event fires while the looking mob runs its sensors and behaviors: a handler must not lock the brain of that mob (for example `write_nbt` on it), or the tick deadlocks. |
| `LivingDestroyBlockEvent` | `living::LivingDestroyBlockEvent` | Fires for the blocks that a wither breaks and when a mob starts to break a door. A cancel keeps the block. |
| `LivingConversionEvent.Post` | `living::LivingConversionEventPost` | Fires for a hoglin, a piglin and a piglin brute that convert. Pumpkin has no other conversion. |
| `EffectParticleModificationEvent` | `living::EffectParticleModificationEvent` | `visible` and `particle_color` are settable. The particle is always `minecraft:entity_effect`, so its options are the ARGB colour. |
| `MobEffectEvent.Applicable` | `living::MobEffectEventApplicable` | `result` is settable: `Apply`, `Default` or `DoNotApply`. `effect_source` is always `None`. |
| `LivingEquipmentChangeEvent` | `living::LivingEquipmentChangeEvent` | Fires from the equipment diff of the living tick, once for each slot whose stack changed since the last diff, in the order main hand, off hand, feet, legs, chest, head, body, saddle, before the attribute modifiers of the new stack apply. `from` and `to` are copies. The diff also sends the equipment to the clients: a mod that writes an equipment slot calls no send function, and the change reaches the clients and the event at the next tick. An entity that joins the world fires it for each worn stack. |

### The damage container

`DamageContainer` of NeoForge is `living::DamageContainer`. The server creates one for each hit of a living entity and passes it through the events: `entity::EntityDamageEvent` (`LivingIncomingDamageEvent`) has it behind `container()` and `container_mut()`, `LivingDamageEventPre` has it behind the same two methods, and `LivingDamageEventPost` has the final one in its `container` field. The field of the first two events is private: the server owns the container, and a handler uses the two methods.

| NeoForge | IronPumpkin |
| :--- | :--- |
| `event.addReductionModifier(type, function)` | `event.container_mut().add_modifier(Reduction::Armor, \|container, reduction\| ...)` |
| `IReductionFunction.modify(container, reductionIn)` | a closure `Fn(&DamageContainer, f32) -> f32`. A result that is not finite is skipped. |
| `DamageContainer.Reduction` | `Reduction`: `Invulnerability`, `Armor`, `Enchantments`, `MobEffects`, `Absorption` and `InnateResistance` |
| `container.getReduction(type)` | `container.reduction(type)`. It is 0 until the server computes the reduction. |
| `getOriginalDamage`, `getNewDamage`, `setNewDamage` | `original_damage()`, `new_damage()`, `set_new_damage(damage)`. A negative damage becomes 0, and an infinite damage becomes the largest float. |
| `getBlockedDamage`, `getShieldDamage` | `blocked_damage()`, `shield_damage()` |
| `setPostAttackInvulnerabilityTicks`, `setShouldCauseSideEffects` | `set_post_attack_invulnerability_ticks`, `set_should_cause_side_effects` |
| `getInflictedDamage` | `inflicted_damage()`: the damage after `LivingDamageEventPre`. |
| `getSource` | `source()`: set when a handler of the incoming event listens. |

The server runs the functions of a reduction on the vanilla value of that reduction, in the order of insertion, and takes the result from the damage. Only a handler of the incoming event adds a function early enough for the armor, the enchantments and the mob effects: the server computes these reductions before `LivingDamageEventPre`. The absorption comes after it, so a handler of the Pre event adds a function for the absorption only. A reduction that does not happen runs no function: a hit with no resistance effect runs no `MobEffects` function. The `Armor` functions run for every hit, also for a damage that bypasses the armor, with a reduction of 0, as in NeoForge. `Enchantments` and `MobEffects` are two reductions, and `DamageReductions.magic` of the Post event is their sum. `InnateResistance` is the resistance of a witch to the damage of its resistant types.

A hit with a negative damage returns false before the incoming event: no event fires, as in NeoForge (`LivingEntity.java.patch`, "Avoid negative base damage"). Vanilla clamps it to 0 and goes on. The container holds the only damage value. `event.damage()` and `event.set_damage(damage)` of the incoming event, and `new_damage()` and `set_new_damage(damage)` of the Pre event, read and write the damage of the container. A native handler and a Wasm handler at different priorities see the change of each other, as in NeoForge. An infinite damage becomes the largest float, as in vanilla `hurtServer`. A handler sees that value for a damage that is NaN or infinite, and the hit takes it back only when a handler changed it. The rolled-up armadillo and the closed shulker give a negative damage for a hit below their reduction, and that hit returns false too. Change the container with its methods: a handler that replaces it drops the functions, the source and the blocked damage that other handlers set. Custom `DamageScaling` and `DeathMessageType` values, and with them `IScalingFunction` and `IDeathMessageProvider`, have no counterpart: the damage types are generated enums.

v0.2 Wasm plugins get these events through the same dispatch as native mods. The WIT records are in `neoforge-events.wit`, and a v0.2 handler writes back only the fields that NeoForge can set.

## The entity, mob and spawn events

The package `event.entity` and the mob and spawn events of `event.entity.living` map to Pumpkin events. `EntityJoinLevelEvent` is `entity::EntitySpawnEvent`, as before. The other events are in `ironpumpkin_mods::event::level` with the NeoForge name and the parent prefix: `MobSpawnEvent.PositionCheck` is `MobSpawnEventPositionCheck`. Each event carries the live entity as `Arc<dyn EntityBase>`.

| NeoForge event | IronPumpkin event | Notes |
| :--- | :--- | :--- |
| `EntityJoinLevelEvent` | `entity::EntitySpawnEvent` | Fires for a spawn, for each rider that a spawned mob brings and for an entity that loads from its chunk. `loaded_from_disk` is true for a loaded entity. A cancel keeps the entity out of the world. A cancelled loaded entity is gone with the next save of its chunk, as on NeoForge, so a handler that blocks a mob type checks `loaded_from_disk` first. The v0.2 record has no such field. |
| `EntityLeaveLevelEvent` | `level::EntityLeaveLevelEvent` | Fires after the entity left the entity list: a removal, the unload of its chunk, a player that leaves. A lookup in `world` no longer finds the entity. |
| `EntityMobGriefingEvent` | `level::EntityMobGriefingEvent` | `can_grief` is settable and starts at the `mobGriefing` game rule. Fires at the sites where Pumpkin reads the rule for an entity: the turtle egg trample, the farmland trample, the enderman block goals, the remove block goal of zombies, the door break goal, the sheep eating grass, the wither and the piglin item pick-up. A mob explosion fires nothing, because `World::explode` has no source entity. |
| `EntityStruckByLightningEvent` | `level::EntityStruckByLightningEvent` | A cancel spares the entity from the bolt. Pumpkin strikes an entity once per bolt. |
| `EntityTeleportEvent.SpreadPlayersCommand` | `level::EntityTeleportEventSpreadPlayersCommand` | `target` is settable. A cancel leaves the entity where it is. A handler of `entity::EntityTeleportEvent` does not get it. |
| `ProjectileImpactEvent` | `level::ProjectileImpactEvent` | Fires for every projectile before it handles a hit. `ray` is a `ProjectileHit`: a block with its face, or an entity. A cancel skips the hit and the projectile flies on. |
| `EndermanAngerEvent` | `level::EndermanAngerEvent` | Fires when a player without a carved pumpkin stares at the enderman. A cancel makes the stare not count. |
| `MobDespawnEvent` | `level::MobDespawnEvent` | Once per mob and tick, also for a persistent mob. `result` is a `MobDespawnResult`: `Allow` removes the mob now, `Deny` keeps it for this tick. |
| `MobSpawnEvent.PositionCheck`, `MobSpawnEvent.SpawnPlacementCheck` | `level::MobSpawnEventPositionCheck`, `MobSpawnEventSpawnPlacementCheck` | `result` is a `MobSpawnResult`: `Succeed`, `Default` or `Fail`. `spawn_type` is an `EntitySpawnReason`. The placement check has `default_result`, the result of the spawn rules, and no random source. |
| `MobSplitEvent` | `level::MobSplitEvent` | `children` is settable. A child must be a new entity: the server skips a child that is already in the world. A cancel spawns no child. |
| `SpawnClusterSizeEvent` | `level::SpawnClusterSizeEvent` | `size` is settable and starts at the limit per chunk of the entity type. |
| `EntityInvulnerabilityCheckEvent` | `level::EntityInvulnerabilityCheckEvent` | `invulnerable` is settable. `damage_type` and `attacker` stand for the `DamageSource`. Fires for living entities, item entities, armor stands, item frames, paintings and end crystals. |
| `XpOrbTargetingEvent` | `level::XpOrbTargetingEvent` | Fires in each tick that an experience orb follows nobody, follows a spectator or follows a player more than 8 blocks away. `following_player` is a decision: `None` is no decision, `Some(None)` follows nobody, `Some(Some(player))` follows that player, also one farther than `scan_distance` (8). With no decision the orb follows the nearest player that is no spectator. The orb never follows a spectator or a dying player. Orbs merge as in vanilla: an orb adds the orbs of the same value around it into its `count` in the tick with `tickCount % 20 == 1`, an award merges into an orb of the area, and each touch of a player gives one award of `value`. The merge scan does not fire the event. |
| `EntityEvent.EnteringSection` | `level::EntityEventEnteringSection` | Fires in `Entity::set_pos` when an entity of the world moves into another chunk section, players included. `packed_old_pos` and `packed_new_pos` are `SectionPos.asLong` values; `old_pos`, `new_pos` and `did_chunk_change` decode them. An entity that is not in its world yet fires nothing. It fires on each move across a section border, so keep the handler short. |
| `EntityEvent.EntityConstructing` | `level::EntityEventEntityConstructing` | Fires once per entity at the end of `Entity::from_uuid_with_id`, before the entity reads its saved data, joins a world or ticks. `entity` is the base `Entity` by value, not the mob type that holds it, and not an `Arc`. Set attachments here with `AttachmentAccess`: a saved value of the same attachment replaces the value when the entity loads. The v0.2 record has the id, the UUID and the type of the entity, and no setter. |

The despawn, griefing, invulnerability, spawn and cluster events fire for each mob and check, behind the handler check of the fire site. Keep these handlers short. Some fire under a lock, so a handler must not go back to the locked object:

- `EntityMobGriefingEvent` from a goal and `EndermanAngerEvent` fire inside the AI tick of the mob, under the lock of its goal selector or target selector. Do not change the goals of that mob from the handler.
- The spawn checks of chunk generation (`MobSpawnEventPositionCheck` and `MobSpawnEventSpawnPlacementCheck` with `ChunkGeneration`) fire on the generation thread, while the chunk is generated. A handler that reads or changes the world around the new chunk can wait for that chunk and deadlock.
- `EntityLeaveLevelEvent` of an ender dragon that the dragon fight removes on its first scan fires under the lock of the dragon fight. Do not damage an end crystal from that handler. v0.2 Wasm plugins get the events through the same dispatch; the records are in `neoforge-events.wit`. A Wasm handler of `MobSplitEvent` can only drop or reorder the children, and a spread target that is not finite is ignored.

`EntityEvent.Size` stays planned; the mapping table gives the reason.

## Causes: what a `FakePlayer` did

A NeoForge mod often acts through a `FakePlayer`: a machine breaks a block as a fake player, so the break events fire with that player. IronPumpkin has no fake players. A mod calls the Pumpkin method of the vanilla action with the entity that acts, and the method fires the Pumpkin event of that action, with the same dispatch as for a real player. Native mods and v0.2 Wasm plugins see the event and can cancel it.

The server resolves the cause of the event:

- A player is its own cause.
- Another entity resolves to its owner (`EntityBase::get_owner_entity`). A projectile resolves to the player that shot it. So do primed TNT (the igniter), evoker fangs, an area effect cloud, a tamed animal, a horse, a vex and a thrown item (its owner or thrower). `BlockBreakEvent` carries that player in `player`. An owner that is not a player gives `player = None`.
- A block entity has no entity. A machine calls the method without a cause, and the event has no player, as for a piston.

| NeoForge call | IronPumpkin method | Event |
| :--- | :--- | :--- |
| `level.destroyBlock(pos, drop, entity)` | `World::destroy_block(&pos, drop, Some(entity))` | `BlockBreakEvent`, which NeoForge does not post here. Returns `false` when cancelled. |
| `BlockItem.place` with a fake player, or `EventHooks.onBlockPlace` before `level.setBlock` | `World::place_block(&pos, state, entity)` | `block::BlockPlaceEvent` when the cause is a player, `level::BlockEventEntityPlaceEvent` for another entity, as for the placements of the game. Returns `false` when cancelled. |
| `level.addFreshEntity(entity)` | `World::spawn_entity(entity)` | `EntitySpawnEvent`. Returns `false` when cancelled. |
| `entity.hurtServer(level, source, amount)` | `damage_with_context(caller, amount, type, position, source, cause)` | `EntityDamageEvent`, then `EntityDamageByEntityEvent` or `EntityDamageByBlockEvent`, for a mob, a player or an item entity. A death fires `EntityDeathEvent`. Other entities fire no damage event yet. |
| `level.setBlock(pos, state, flags)` | `World::set_block_state(&pos, state, flags)` | No event, as in vanilla. Use it for the internal state of a machine. |

A mining laser that breaks the block it hits:

```java
@Override
protected void onHitBlock(BlockHitResult hit) {
    super.onHitBlock(hit);
    level().destroyBlock(hit.getBlockPos(), true, this);
}
```

```rust
use std::sync::Arc;

use ironpumpkin_mods::{entity::EntityBase, math::position::BlockPos, world::World};

// `BlockBreakEvent` fires with the player that shot the laser.
fn on_hit_block(world: &Arc<World>, laser: &dyn EntityBase, pos: BlockPos) {
    world.destroy_block(&pos, true, Some(laser));
}
```

The table "Mutators and their events" of `design.md` in the change folder lists every method and its event.

---

## Wasm plugins and the NeoForge events

The events that IronPumpkin adds for NeoForge are in their own WIT interface, `neoforge-events`
(`crates/pumpkin-plugin-wit/v0.2/neoforge-events.wit`). The Pumpkin events stay in `event` with the
contract of upstream, so a plugin that you build with the upstream SDK loads on IronPumpkin.

Register a handler by the name of the event, and read its data with the function of the event:

```wit
register-event: func(context: borrow<context>, handler-id: u32, name: string, event-priority: event-priority, blocking: bool) -> result<_, string>;
get-living-drops: func(event: borrow<event>) -> result<living-drops-event-data>;
set-living-drops: func(event: borrow<event>, data: living-drops-event-data) -> result;
```

`handle-event` receives the event under your handler ID, as for a Pumpkin event. `register-event`
returns an error for a name that the server does not know. The comment above each `get` function gives
the name.

The Rust SDK (`pumpkin-plugin-api`) has the same events in `events::neoforge`:

```rust,ignore
struct KeepDrops;

impl NeoForgeEventHandler<LivingDropsEventData> for KeepDrops {
    async fn handle(&self, _server: Server, event: NeoForgeEventRef<'_, LivingDropsEventData>) {
        let _ = event.update(|drops| drops.cancelled = true);
    }
}

context.register_neoforge_event_handler::<LivingDropsEventData, _>(KeepDrops, EventPriority::Normal, true)?;
```

### Rebuild a plugin that used the events before

A plugin that was built against an IronPumpkin SDK with these events in `event-type` does not load:
the server refuses it with `expected enum of 285 names`. Change the source and build it once more:

1. Update the SDK, or copy the WIT folder again.
2. Replace `context.register-event(id, event-type::living-drops, ...)` with
   `neoforge-events.register-event(context, id, "LivingDropsEvent", ...)`.
3. Replace `event.get-living-drops()` with `neoforge-events.get-living-drops(event)`, and each `set` the
   same way. The records keep their names and fields.
4. The records `block-break-event`, `block-place-event`, `block-multi-place-event`, `chunk-load-event` and
   `player-interact-event` have the upstream fields again. Read the other fields with
   `get-block-break-details`, `get-block-place-details`, `get-block-multi-place-details`,
   `get-chunk-load-details` and `get-player-interact-details`. `set-player-interact-details` writes
   `use-block`, `use-item` and `cancellation-result`.
5. The records `s-client-information-play` and `config-s-client-information-config` have no
   `particle-status`. Use `ClientInformationUpdatedEvent`.

After this rebuild, a new event of IronPumpkin does not affect the plugin: a published record or enum
of `neoforge-events` never changes, and new data comes with a new function.

## Do and don't

**Do**

- Register all handlers in `NativeMod::init`. The server applies them when `init` returns.
- Port a NeoForge listener that changes or cancels an event with `blocking = true`.
- Use a non-blocking handler to read the final state of an event.
- Set `receive_canceled = true` for a listener that had `receiveCanceled = true`.
- Import the `Cancellable` trait to call `set_cancelled`.
- Read the documentation comment of a Pumpkin event. It names the NeoForge class, the fire site and the fields that the server reads back.

**Don't**

- Do not implement `handle` for a handler that you register as blocking. The server never calls it.
- Do not hold a lock of your own state while you fire an event from a handler.
- Do not change a field that the server does not read back. The change has no effect.
- Do not wait for a result setter. Events with a result are planned, except `ItemEntityPickupEventPre` (`TriState`) and `ArrowNockEvent` (`InteractionResult`).
- Do not expect a handler to run for an event that no fire site fires.
- Do not panic in a handler. The panic hook of the server writes a crash report and exits at once.
