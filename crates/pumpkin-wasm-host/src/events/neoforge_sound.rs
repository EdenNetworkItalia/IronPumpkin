//! The Wasm conversions of the `NeoForge` 26.3 `PlayLevelSoundEvent.AtPosition` and
//! `PlayLevelSoundEvent.AtEntity`.
//!
//! A blocking handler writes back the sound, the category, the volume, the pitch and the cancel.
//! The other fields keep the native values, as `NeoForge` has no setter for them.

use pumpkin_core::{
    plugin::world::{PlayLevelSoundEventAtEntity, PlayLevelSoundEventAtPosition},
    world::sound::{SoundHolder, sound_holder_from_name, sound_holder_name},
};
use pumpkin_protocol::IdOr;

use crate::{
    events::neoforge_support::{
        add, from_wit_sound_category, to_wasm_position, to_wit_sound_category,
    },
    pumpkin::plugin::neoforge_events::{
        PlayLevelSoundEventAtEntityData, PlayLevelSoundEventAtPositionData,
    },
};

macro_rules! sound_event {
    ($($event:tt)*) => {
        neoforge_event!($($event)*);
    };
}

/// The name of a sound event: a vanilla sound has the `minecraft:` namespace.
fn wit_sound_name(sound: &SoundHolder) -> String {
    match sound {
        IdOr::Id(_) => format!("minecraft:{}", sound_holder_name(sound)),
        IdOr::Value(_) => sound_holder_name(sound),
    }
}

/// Replaces `sound` with the sound of `name` when the name changed, so a sound that the handler
/// leaves alone keeps its fixed range.
fn apply_sound(sound: &mut Option<SoundHolder>, name: Option<&str>) {
    if sound.as_ref().map(wit_sound_name).as_deref() != name {
        *sound = name.map(sound_holder_from_name);
    }
}

sound_event!(
    PlayLevelSoundEventAtPosition,
    PlayLevelSoundEventAtPositionData,
    |this, state| PlayLevelSoundEventAtPositionData {
        target_world: add(state, this.world.clone())?,
        position: to_wasm_position(this.position),
        sound: this.sound.as_ref().map(wit_sound_name),
        source: to_wit_sound_category(this.source),
        original_volume: this.original_volume,
        original_pitch: this.original_pitch,
        new_volume: this.new_volume,
        new_pitch: this.new_pitch,
        cancelled: this.cancelled,
    },
    |target, data| {
        apply_sound(&mut target.sound, data.sound.as_deref());
        target.source = from_wit_sound_category(data.source);
        target.new_volume = data.new_volume;
        target.new_pitch = data.new_pitch;
        target.cancelled = data.cancelled;
    }
);

sound_event!(
    PlayLevelSoundEventAtEntity,
    PlayLevelSoundEventAtEntityData,
    |this, state| PlayLevelSoundEventAtEntityData {
        entity: add(state, this.entity.clone())?,
        target_world: add(state, this.world.clone())?,
        sound: this.sound.as_ref().map(wit_sound_name),
        source: to_wit_sound_category(this.source),
        original_volume: this.original_volume,
        original_pitch: this.original_pitch,
        new_volume: this.new_volume,
        new_pitch: this.new_pitch,
        cancelled: this.cancelled,
    },
    |target, data| {
        apply_sound(&mut target.sound, data.sound.as_deref());
        target.source = from_wit_sound_category(data.source);
        target.new_volume = data.new_volume;
        target.new_pitch = data.new_pitch;
        target.cancelled = data.cancelled;
    }
);

neoforge_cleanup!(PlayLevelSoundEventAtPositionData { target_world });
neoforge_cleanup!(PlayLevelSoundEventAtEntityData {
    entity,
    target_world
});
