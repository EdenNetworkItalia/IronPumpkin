//! The v0.2 conversions of the `NeoForge` 26.3 player events (`event.entity.player`) of
//! `pumpkin_core::plugin::player`, and of `PlayerEnchantItemEvent` and
//! `GrindstoneEventOnTakeItem`.
//!
//! A blocking handler writes back only the settable fields; the other fields keep the native
//! values, as `NeoForge` has no setter for them.

use crate::state::PluginHostState;
use pumpkin_core::{
    entity::player::{ChatMode, ParticleStatus},
    net::PlayerConfig,
    plugin::{
        enchantment::PlayerEnchantItemEvent,
        inventory::grindstone_take::GrindstoneEventOnTakeItem,
        player::{
            AdvancementEventAdvancementProgressEvent, AdvancementProgressType, AnvilCraftEventPost,
            AnvilCraftEventPre, ArrowLooseEvent, ArrowNockEvent, ClientInformationUpdatedEvent,
            CriticalHitEvent, ItemEntityPickupEventPost, ItemEntityPickupEventPre,
            PlayerEventBreakSpeed, PlayerEventClone, PlayerEventHarvestCheck,
            PlayerEventLoadFromFile, PlayerEventNameFormat, PlayerEventSaveToFile,
            PlayerEventStartTracking, PlayerEventStopTracking, PlayerEventTabListNameFormat,
            PlayerFlyableFallEvent, PlayerSwitchHotbarSlotEventPost, PlayerXpEventPickupXp,
            SweepAttackEvent, TradeWithVillagerEvent,
        },
    },
};
use pumpkin_protocol::java::client::play::MerchantOffer;
use wasmtime::component::Resource;

use crate::{
    events::{
        CleanupEvent, ToFromWasmEvent,
        neoforge::{
            add, add_item_stack, discard, from_wasm_interaction_result, from_wasm_tri_state,
            take_item_stack, to_wasm_interaction_result, to_wasm_tri_state,
        },
        to_wasm_block_position, to_wasm_hand,
    },
    item_stack::to_wit_enchantment,
    pumpkin::plugin::{
        item_stack::EnchantmentValue,
        neoforge_events::{
            AdvancementEventAdvancementProgressEventData,
            AdvancementProgressSnapshot as WitAdvancementProgressSnapshot,
            AdvancementProgressType as WitAdvancementProgressType, AnvilCraftEventPostData,
            AnvilCraftEventPreData, ArrowLooseEventData, ArrowNockEventData,
            ChatMode as WitChatMode, ClientInformation, ClientInformationUpdatedEventData,
            CriticalHitEventData, GrindstoneEventOnTakeItemData, ItemEntityPickupEventPostData,
            ItemEntityPickupEventPreData, MerchantOffer as WitMerchantOffer,
            ParticleStatus as WitParticleStatus, PlayerEnchantItemEventData,
            PlayerEventBreakSpeedData, PlayerEventCloneData, PlayerEventHarvestCheckData,
            PlayerEventLoadFromFileData, PlayerEventNameFormatData, PlayerEventSaveToFileData,
            PlayerEventStartTrackingData, PlayerEventStopTrackingData,
            PlayerEventTabListNameFormatData, PlayerFlyableFallEventData,
            PlayerSwitchHotbarSlotEventPostData, PlayerXpEventPickupXpData, SweepAttackEventData,
            TradeWithVillagerEventData,
        },
        text::TextComponent as WitTextComponent,
    },
};

fn take_text(
    state: &mut PluginHostState,
    res: Resource<WitTextComponent>,
) -> Option<pumpkin_util::text::TextComponent> {
    state.take(res).ok()
}

fn to_wasm_offer(state: &mut PluginHostState, offer: &MerchantOffer) -> WitMerchantOffer {
    WitMerchantOffer {
        base_cost_a: add_item_stack(state, &offer.base_cost_a.0),
        cost_b: offer
            .cost_b
            .as_ref()
            .map(|cost| add_item_stack(state, &cost.0)),
        output: add_item_stack(state, &offer.output.0),
        reward_exp: offer.reward_exp,
        uses: offer.uses,
        max_uses: offer.max_uses,
        xp: offer.xp,
        special_price: offer.special_price,
        price_multiplier: offer.price_multiplier,
        demand: offer.demand,
    }
}

const fn to_wasm_chat_mode(mode: &ChatMode) -> WitChatMode {
    match mode {
        ChatMode::Enabled => WitChatMode::Enabled,
        ChatMode::CommandsOnly => WitChatMode::CommandsOnly,
        ChatMode::Hidden => WitChatMode::Hidden,
    }
}

const fn to_wasm_particle_status(status: ParticleStatus) -> WitParticleStatus {
    match status {
        ParticleStatus::All => WitParticleStatus::All,
        ParticleStatus::Decreased => WitParticleStatus::Decreased,
        ParticleStatus::Minimal => WitParticleStatus::Minimal,
    }
}

fn to_wasm_client_information(config: &PlayerConfig) -> ClientInformation {
    ClientInformation {
        locale: config.locale.clone(),
        view_distance: config.view_distance.get(),
        chat_mode: to_wasm_chat_mode(&config.chat_mode),
        chat_colors: config.chat_colors,
        skin_parts: config.skin_parts,
        main_hand: to_wasm_hand(config.main_hand),
        text_filtering: config.text_filtering,
        server_listing: config.server_listing,
        particle_status: to_wasm_particle_status(config.particle_status),
    }
}

macro_rules! player_event {
    ($($event:tt)*) => {
        neoforge_event!($($event)*);
    };
}

impl ToFromWasmEvent for AnvilCraftEventPre {
    type Wit = AnvilCraftEventPreData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> AnvilCraftEventPreData {
        AnvilCraftEventPreData {
            player: add(state, self.player.clone()),
            left: add_item_stack(state, &self.left),
            right: add_item_stack(state, &self.right),
            output: add_item_stack(state, &self.output),
            new_left: add_item_stack(state, &self.new_left),
            new_right: add_item_stack(state, &self.new_right),
            cancelled: self.cancelled,
        }
    }

    fn apply_wasm_event(&mut self, data: AnvilCraftEventPreData, state: &mut PluginHostState) {
        discard(state, &data.player);
        discard(state, &data.left);
        discard(state, &data.right);
        discard(state, &data.output);
        if let Some(stack) = take_item_stack(state, data.new_left) {
            self.new_left = stack;
        }
        if let Some(stack) = take_item_stack(state, data.new_right) {
            self.new_right = stack;
        }
        self.cancelled = data.cancelled;
    }

    fn from_wasm_event(_data: AnvilCraftEventPreData, _state: &mut PluginHostState) -> Self {
        panic!("Cannot construct AnvilCraftEventPre from WASM")
    }
}

player_event!(
    AnvilCraftEventPost,
    AnvilCraftEventPostData,
    |this, state| AnvilCraftEventPostData {
        player: add(state, this.player.clone()),
        left: add_item_stack(state, &this.left),
        right: add_item_stack(state, &this.right),
        output: add_item_stack(state, &this.output),
    },
    |target, data| {}
);

player_event!(
    ArrowNockEvent,
    ArrowNockEventData,
    |this, state| ArrowNockEventData {
        player: add(state, this.player.clone()),
        bow: add_item_stack(state, &this.bow),
        hand: to_wasm_hand(this.hand),
        target_world: add(state, this.world.clone()),
        has_ammo: this.has_ammo,
        action: this.action.map(to_wasm_interaction_result),
        cancelled: this.cancelled,
    },
    |target, data| {
        target.action = data.action.map(from_wasm_interaction_result);
        target.cancelled = data.cancelled;
    }
);

player_event!(
    ArrowLooseEvent,
    ArrowLooseEventData,
    |this, state| ArrowLooseEventData {
        player: add(state, this.player.clone()),
        bow: add_item_stack(state, &this.bow),
        target_world: add(state, this.world.clone()),
        has_ammo: this.has_ammo,
        charge: this.charge,
        cancelled: this.cancelled,
    },
    |target, data| {
        target.charge = data.charge;
        target.cancelled = data.cancelled;
    }
);

player_event!(
    CriticalHitEvent,
    CriticalHitEventData,
    |this, state| CriticalHitEventData {
        player: add(state, this.player.clone()),
        target: add(state, this.target.clone()),
        vanilla_multiplier: this.vanilla_multiplier,
        vanilla_critical: this.vanilla_critical,
        damage_multiplier: this.damage_multiplier,
        critical_hit: this.critical_hit,
        disable_sweep: this.disable_sweep,
    },
    |target, data| {
        target.damage_multiplier = data.damage_multiplier;
        target.critical_hit = data.critical_hit;
        target.disable_sweep = data.disable_sweep;
    }
);

player_event!(
    SweepAttackEvent,
    SweepAttackEventData,
    |this, state| SweepAttackEventData {
        player: add(state, this.player.clone()),
        target: add(state, this.target.clone()),
        vanilla_sweep: this.vanilla_sweep,
        sweeping: this.sweeping,
        cancelled: this.cancelled,
    },
    |target, data| {
        target.sweeping = data.sweeping;
        target.cancelled = data.cancelled;
    }
);

player_event!(
    PlayerEventBreakSpeed,
    PlayerEventBreakSpeedData,
    |this, state| PlayerEventBreakSpeedData {
        player: add(state, this.player.clone()),
        state_id: this.state.id.as_u16(),
        original_speed: this.original_speed,
        new_speed: this.new_speed,
        block_pos: this.pos.map(to_wasm_block_position),
        cancelled: this.cancelled,
    },
    |target, data| {
        target.new_speed = data.new_speed;
        target.cancelled = data.cancelled;
    }
);

player_event!(
    PlayerEventHarvestCheck,
    PlayerEventHarvestCheckData,
    |this, state| PlayerEventHarvestCheckData {
        player: add(state, this.player.clone()),
        state_id: this.state.id.as_u16(),
        block_pos: to_wasm_block_position(this.pos),
        can_harvest: this.can_harvest,
    },
    |target, data| {
        target.can_harvest = data.can_harvest;
    }
);

impl ToFromWasmEvent for PlayerEventNameFormat {
    type Wit = PlayerEventNameFormatData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> PlayerEventNameFormatData {
        PlayerEventNameFormatData {
            player: add(state, self.player.clone()),
            username: add(state, self.username.clone()),
            display_name: add(state, self.display_name.clone()),
        }
    }

    fn apply_wasm_event(&mut self, data: PlayerEventNameFormatData, state: &mut PluginHostState) {
        discard(state, &data.player);
        discard(state, &data.username);
        if let Some(name) = take_text(state, data.display_name) {
            self.display_name = name;
        }
    }

    fn from_wasm_event(_data: PlayerEventNameFormatData, _state: &mut PluginHostState) -> Self {
        panic!("Cannot construct PlayerEventNameFormat from WASM")
    }
}

impl ToFromWasmEvent for PlayerEventTabListNameFormat {
    type Wit = PlayerEventTabListNameFormatData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> PlayerEventTabListNameFormatData {
        PlayerEventTabListNameFormatData {
            player: add(state, self.player.clone()),
            display_name: self.display_name.clone().map(|name| add(state, name)),
        }
    }

    fn apply_wasm_event(
        &mut self,
        data: PlayerEventTabListNameFormatData,
        state: &mut PluginHostState,
    ) {
        discard(state, &data.player);
        // A handle that is no text keeps the name of the handlers before.
        self.display_name = data
            .display_name
            .and_then(|name| take_text(state, name).or_else(|| self.display_name.take()));
    }

    fn from_wasm_event(
        _data: PlayerEventTabListNameFormatData,
        _state: &mut PluginHostState,
    ) -> Self {
        panic!("Cannot construct PlayerEventTabListNameFormat from WASM")
    }
}

player_event!(
    PlayerEventStartTracking,
    PlayerEventStartTrackingData,
    |this, state| PlayerEventStartTrackingData {
        player: add(state, this.player.clone()),
        target: add(state, this.target.clone()),
    },
    |target, data| {}
);

player_event!(
    PlayerEventStopTracking,
    PlayerEventStopTrackingData,
    |this, state| PlayerEventStopTrackingData {
        player: add(state, this.player.clone()),
        target: add(state, this.target.clone()),
    },
    |target, data| {}
);

player_event!(
    PlayerEventLoadFromFile,
    PlayerEventLoadFromFileData,
    |this, state| PlayerEventLoadFromFileData {
        player: add(state, this.player.clone()),
        player_directory: this.player_directory.to_string_lossy().into_owned(),
        player_uuid: this.player_uuid.clone(),
    },
    |target, data| {}
);

player_event!(
    PlayerEventSaveToFile,
    PlayerEventSaveToFileData,
    |this, state| PlayerEventSaveToFileData {
        player: add(state, this.player.clone()),
        player_directory: this.player_directory.to_string_lossy().into_owned(),
        player_uuid: this.player_uuid.clone(),
    },
    |target, data| {}
);

player_event!(
    AdvancementEventAdvancementProgressEvent,
    AdvancementEventAdvancementProgressEventData,
    |this, state| AdvancementEventAdvancementProgressEventData {
        player: add(state, this.player.clone()),
        advancement_id: this.advancement_id.clone(),
        advancement_progress: WitAdvancementProgressSnapshot {
            done: this.advancement_progress.done,
            completed_criteria: this.advancement_progress.completed_criteria.clone(),
            remaining_criteria: this.advancement_progress.remaining_criteria.clone(),
        },
        criterion_name: this.criterion_name.clone(),
        progress_type: match this.progress_type {
            AdvancementProgressType::Grant => WitAdvancementProgressType::Grant,
            AdvancementProgressType::Revoke => WitAdvancementProgressType::Revoke,
        },
    },
    |target, data| {}
);

player_event!(
    PlayerEventClone,
    PlayerEventCloneData,
    |this, state| PlayerEventCloneData {
        player: add(state, this.player.clone()),
        original: add(state, this.original.clone()),
        was_death: this.was_death,
    },
    |target, data| {}
);

player_event!(
    PlayerFlyableFallEvent,
    PlayerFlyableFallEventData,
    |this, state| PlayerFlyableFallEventData {
        player: add(state, this.player.clone()),
        distance: this.distance,
        multiplier: this.multiplier,
    },
    |target, data| {}
);

player_event!(
    PlayerXpEventPickupXp,
    PlayerXpEventPickupXpData,
    |this, state| PlayerXpEventPickupXpData {
        player: add(state, this.player.clone()),
        orb: add(state, this.orb.clone()),
        amount: this.amount,
        cancelled: this.cancelled,
    },
    |target, data| {
        target.cancelled = data.cancelled;
    }
);

player_event!(
    ItemEntityPickupEventPre,
    ItemEntityPickupEventPreData,
    |this, state| ItemEntityPickupEventPreData {
        player: add(state, this.player.clone()),
        item_entity: add(state, this.item_entity.clone()),
        can_pickup: to_wasm_tri_state(this.can_pickup),
    },
    |target, data| {
        target.can_pickup = from_wasm_tri_state(data.can_pickup);
    }
);

player_event!(
    ItemEntityPickupEventPost,
    ItemEntityPickupEventPostData,
    |this, state| ItemEntityPickupEventPostData {
        player: add(state, this.player.clone()),
        item_entity: add(state, this.item_entity.clone()),
        original_stack: add_item_stack(state, &this.original_stack),
        current_stack: add_item_stack(state, &this.current_stack),
    },
    |target, data| {}
);

player_event!(
    PlayerSwitchHotbarSlotEventPost,
    PlayerSwitchHotbarSlotEventPostData,
    |this, state| PlayerSwitchHotbarSlotEventPostData {
        player: add(state, this.player.clone()),
        old_slot_index: this.old_slot_index,
        new_slot_index: this.new_slot_index,
    },
    |target, data| {}
);

player_event!(
    TradeWithVillagerEvent,
    TradeWithVillagerEventData,
    |this, state| TradeWithVillagerEventData {
        player: add(state, this.player.clone()),
        offer: to_wasm_offer(state, &this.offer),
        villager: add(state, this.villager.clone()),
    },
    |target, data| {}
);

player_event!(
    ClientInformationUpdatedEvent,
    ClientInformationUpdatedEventData,
    |this, state| ClientInformationUpdatedEventData {
        player: add(state, this.player.clone()),
        old_information: to_wasm_client_information(&this.old_information),
        updated_information: to_wasm_client_information(&this.updated_information),
    },
    |target, data| {}
);

impl ToFromWasmEvent for PlayerEnchantItemEvent {
    type Wit = PlayerEnchantItemEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> PlayerEnchantItemEventData {
        PlayerEnchantItemEventData {
            player: add(state, self.player.clone()),
            enchanted_item: add_item_stack(state, &self.enchanted_item),
            enchantments: self
                .enchantments
                .iter()
                .map(|(enchantment, level)| EnchantmentValue {
                    enchantment: to_wit_enchantment(enchantment),
                    level: level.cast_unsigned(),
                })
                .collect(),
        }
    }

    fn apply_wasm_event(&mut self, data: PlayerEnchantItemEventData, state: &mut PluginHostState) {
        discard(state, &data.player);
        // NeoForge `getEnchantedItem` returns the live stack: a guest edit reaches the table.
        if let Some(stack) = take_item_stack(state, data.enchanted_item) {
            self.enchanted_item = stack;
        }
    }

    fn from_wasm_event(_data: PlayerEnchantItemEventData, _state: &mut PluginHostState) -> Self {
        panic!("Cannot construct PlayerEnchantItemEvent from WASM")
    }
}

impl ToFromWasmEvent for GrindstoneEventOnTakeItem {
    type Wit = GrindstoneEventOnTakeItemData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> GrindstoneEventOnTakeItemData {
        GrindstoneEventOnTakeItemData {
            player: add(state, self.player.clone()),
            block_pos: to_wasm_block_position(self.pos),
            top: add_item_stack(state, &self.top),
            bottom: add_item_stack(state, &self.bottom),
            xp: self.xp,
            new_top: add_item_stack(state, &self.new_top),
            new_bottom: add_item_stack(state, &self.new_bottom),
            cancelled: self.cancelled,
        }
    }

    fn apply_wasm_event(
        &mut self,
        data: GrindstoneEventOnTakeItemData,
        state: &mut PluginHostState,
    ) {
        discard(state, &data.player);
        discard(state, &data.top);
        discard(state, &data.bottom);
        if let Some(stack) = take_item_stack(state, data.new_top) {
            self.new_top = stack;
        }
        if let Some(stack) = take_item_stack(state, data.new_bottom) {
            self.new_bottom = stack;
        }
        self.xp = data.xp;
        self.cancelled = data.cancelled;
    }

    fn from_wasm_event(_data: GrindstoneEventOnTakeItemData, _state: &mut PluginHostState) -> Self {
        panic!("Cannot construct GrindstoneEventOnTakeItem from WASM")
    }
}

neoforge_cleanup!(AnvilCraftEventPreData {
    player,
    left,
    right,
    output,
    new_left,
    new_right
});
neoforge_cleanup!(AnvilCraftEventPostData {
    player,
    left,
    right,
    output
});
neoforge_cleanup!(ArrowNockEventData {
    player,
    bow,
    target_world
});
neoforge_cleanup!(ArrowLooseEventData {
    player,
    bow,
    target_world
});
neoforge_cleanup!(CriticalHitEventData { player, target });
neoforge_cleanup!(SweepAttackEventData { player, target });
neoforge_cleanup!(PlayerEventStartTrackingData { player, target });
neoforge_cleanup!(PlayerEventStopTrackingData { player, target });
neoforge_cleanup!(PlayerXpEventPickupXpData { player, orb });
neoforge_cleanup!(ItemEntityPickupEventPreData {
    player,
    item_entity
});
neoforge_cleanup!(AdvancementEventAdvancementProgressEventData { player });
neoforge_cleanup!(PlayerEventCloneData { player, original });
neoforge_cleanup!(PlayerEventBreakSpeedData { player });
neoforge_cleanup!(PlayerEventHarvestCheckData { player });
neoforge_cleanup!(PlayerEventLoadFromFileData { player });
neoforge_cleanup!(PlayerEventSaveToFileData { player });
neoforge_cleanup!(PlayerFlyableFallEventData { player });
neoforge_cleanup!(PlayerSwitchHotbarSlotEventPostData { player });
neoforge_cleanup!(ClientInformationUpdatedEventData { player });
neoforge_cleanup!(PlayerEventNameFormatData {
    player,
    username,
    display_name
});
neoforge_cleanup!(PlayerEventTabListNameFormatData {
    player,
    display_name
});
neoforge_cleanup!(ItemEntityPickupEventPostData {
    player,
    item_entity,
    original_stack,
    current_stack
});
neoforge_cleanup!(PlayerEnchantItemEventData {
    player,
    enchanted_item
});
neoforge_cleanup!(GrindstoneEventOnTakeItemData {
    player,
    top,
    bottom,
    new_top,
    new_bottom
});

impl CleanupEvent for TradeWithVillagerEventData {
    fn cleanup_event(&self, state: &mut PluginHostState) {
        discard(state, &self.player);
        discard(state, &self.villager);
        discard(state, &self.offer.base_cost_a);
        if let Some(cost) = &self.offer.cost_b {
            discard(state, cost);
        }
        discard(state, &self.offer.output);
    }
}
