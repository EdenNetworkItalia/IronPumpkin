//! Saved data of a player that this server does not use. It is inactive and goes back into the
//! player file: see [`crate::entity::unread`].

use std::sync::{Arc, MutexGuard, PoisonError};

use pumpkin_data::dimension::Dimension;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag, unread::Unread};
use pumpkin_util::math::vector3::Vector3;

use super::Player;
use crate::entity::unread::{place_record, warn_kept};
use crate::server::Server;

const SHOULDER_KEYS: [&str; 2] = ["ShoulderEntityLeft", "ShoulderEntityRight"];
const POSITION_KEYS: [&str; 3] = ["Dimension", "Pos", "Rotation"];
const RESPAWN_KEYS: [&str; 6] = [
    "respawn",
    "SpawnX",
    "SpawnY",
    "SpawnZ",
    "SpawnDimension",
    "SpawnForced",
];

/// The root keys that the player save reads or writes. Their saved value never comes back from
/// [`UnreadPlayerData::root`]: a missing key says that the value is gone. Sorted.
const MODELLED_KEYS: &[&str] = &[
    "AbsorptionAmount",
    "Air",
    "AirSupply",
    "BukkitValues",
    "CustomName",
    "CustomNameVisible",
    "DataVersion",
    "DeathTime",
    "Dimension",
    "DrowningTick",
    "EnderItems",
    "FallDistance",
    "FallFlying",
    "Fire",
    "Glowing",
    "HasPlayedBefore",
    "HasVisualFire",
    "Health",
    "Inventory",
    "Invulnerable",
    "LastDeathLocation",
    "Motion",
    "NoGravity",
    "OnGround",
    "Passengers",
    "PortalCooldown",
    "Pos",
    "PumpkinBeaconRefunds",
    "PumpkinCustomData",
    "PumpkinDeathKeepsInventory",
    "RootVehicle",
    "Rotation",
    "Score",
    "SelectedItemSlot",
    "ShoulderEntityLeft",
    "ShoulderEntityRight",
    "Silent",
    "SleepTimer",
    "SpawnDimension",
    "SpawnForced",
    "SpawnX",
    "SpawnY",
    "SpawnZ",
    "Statistics",
    "Tags",
    "Team",
    "TicksFrozen",
    "UUID",
    "XpLevel",
    "XpP",
    "XpSeed",
    "XpTotal",
    "abilities",
    "active_effects",
    "attributes",
    "current_explosion_impact_pos",
    "current_impulse_context_reset_grace_time",
    "data",
    "equipment",
    "fall_distance",
    "foodExhaustionLevel",
    "foodLevel",
    "foodSaturationLevel",
    "foodTickTimer",
    "id",
    "invulnerable_time",
    "ironpumpkin:replaced_attachments",
    "last_hurt_by_mob",
    "last_hurt_by_player",
    "last_hurt_by_player_memory_time",
    "leash",
    "neoforge:attachments",
    "playerGameType",
    "previousPlayerGameType",
    "raid_omen_position",
    "respawn",
    "seenCredits",
    "spawn_extra_particles_on_fall",
    "ticks_since_last_hurt_by_mob",
    "warden_spawn_tracker",
];

/// Whether the player save reads or writes the root key.
#[cfg(test)]
pub fn is_modelled_key(key: &str) -> bool {
    MODELLED_KEYS.binary_search(&key).is_ok()
}

#[derive(Default)]
pub(super) struct UnreadPlayerData {
    /// The root keys that this server does not model.
    root: Unread<NbtCompound>,
    /// The keys of a respawn point in an absent dimension.
    respawn: Unread<NbtCompound>,
    /// `Dimension`, `Pos` and `Rotation` in an absent dimension. The player is at the world spawn
    /// only because of that, so the save keeps them until the game moves the player to another
    /// dimension.
    position: Unread<NbtCompound>,
    /// The ride of [`Player::kept_ride`] did not join the world, because its type is absent or a
    /// plugin cancelled its spawn. It waits there for the next join.
    ride_waits: bool,
}

fn keep_keys(nbt: &NbtCompound, keys: &[&str]) -> Unread<NbtCompound> {
    let mut kept = Unread::<NbtCompound>::default();
    for key in keys {
        if let Some(tag) = nbt.get(key) {
            kept.keep(key, tag.clone());
        }
    }
    kept
}

impl Server {
    /// The world of a saved dimension name, `None` when the dimension is absent.
    pub(crate) fn world_of_saved_dimension(&self, name: &str) -> Option<Arc<crate::world::World>> {
        let dimension = Dimension::from_name(name)?;
        self.worlds
            .load()
            .iter()
            .find(|world| world.dimension.minecraft_name == dimension.minecraft_name)
            .cloned()
    }
}

impl Player {
    fn unread(&self) -> MutexGuard<'_, UnreadPlayerData> {
        self.unread.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_absent_dimension(&self, name: &str) -> bool {
        self.world().server.upgrade().map_or_else(
            || Dimension::from_name(name).is_none(),
            |server| server.world_of_saved_dimension(name).is_none(),
        )
    }

    /// The dimension of the saved respawn point, when it is absent.
    pub(super) fn absent_respawn<'a>(&self, nbt: &'a NbtCompound) -> Option<&'a str> {
        nbt.get_compound("respawn")
            .map_or_else(
                || nbt.get_string("SpawnDimension"),
                |respawn| respawn.get_string("dimension"),
            )
            .filter(|name| self.is_absent_dimension(name))
    }

    pub(super) fn read_unread(&self, nbt: &NbtCompound) {
        let holder = format!("player {}", self.gameprofile.id);
        let mut unread = UnreadPlayerData::default();
        for (key, tag) in &nbt.child_tags {
            let is_kept_shoulder = SHOULDER_KEYS.contains(&key.as_ref())
                && tag.extract_compound().and_then(|e| e.get_string("id"))
                    != Some("minecraft:parrot");
            if is_kept_shoulder || MODELLED_KEYS.binary_search(&key.as_ref()).is_err() {
                warn_kept("player data key", key, &holder);
                unread.root.keep(key, tag.clone());
            }
        }
        if let Some(name) = self.absent_respawn(nbt) {
            warn_kept("dimension", name, &holder);
            unread.respawn = keep_keys(nbt, &RESPAWN_KEYS);
        }
        if let Some(name) = nbt.get_string("Dimension")
            && self.is_absent_dimension(name)
        {
            warn_kept("dimension", name, &holder);
            unread.position = keep_keys(nbt, &POSITION_KEYS);
        }
        *self.unread() = unread;
    }

    /// Puts the inactive data into the save of the player.
    pub(crate) fn write_unread(&self, nbt: &mut NbtCompound) {
        self.stats
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .write_unread(nbt);
        let unread = self.unread();
        unread.root.write_into(nbt);
        if !nbt.has("respawn") {
            unread.respawn.write_into(nbt);
        }
        if !unread.position.is_empty() {
            for key in POSITION_KEYS {
                nbt.child_tags.remove(key);
            }
            unread.position.write_into(nbt);
        }
    }

    /// Whether the player joins at its saved position. Without one it joins at the world spawn.
    pub(crate) fn joins_at_saved_position(&self) -> bool {
        self.has_played_before
            .load(std::sync::atomic::Ordering::Relaxed)
            && !self.is_away_from_saved_position()
    }

    /// Whether the player is at the world spawn because its saved dimension is absent.
    pub(super) fn is_away_from_saved_position(&self) -> bool {
        !self.unread().position.is_empty()
    }

    /// The game moved the player to another dimension or respawned it, so the position in the
    /// absent dimension is over.
    pub(crate) fn forget_unread_position(&self) {
        self.unread().position = Unread::default();
    }

    /// A new respawn point, or its removal, replaces the one in the absent dimension.
    pub(super) fn forget_unread_respawn(&self) {
        self.unread().respawn = Unread::default();
    }

    /// Removes the respawn point, also one in an absent dimension.
    pub fn clear_respawn_point(&self) {
        *self
            .respawn_point
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        self.forget_unread_respawn();
    }

    /// The saved position in an absent dimension: a ride waits there with its player.
    pub(crate) fn absent_position(&self) -> Option<Vector3<f64>> {
        let mut nbt = NbtCompound::new();
        self.unread().position.write_into(&mut nbt);
        saved_position(&nbt)
    }

    /// The player joins without the vehicle of its chunk that it waits for.
    pub(crate) fn forget_saved_attach(&self) {
        self.root_vehicle_uuid.store(None);
    }

    pub(super) fn has_waiting_ride(&self) -> bool {
        self.unread().ride_waits
    }

    /// Moves a ride that waits in the player file to the player, whose save is `data`: both are at
    /// one place, as in every file. In an absent dimension both keep their saved place.
    pub(crate) fn place_waiting_ride(&self, root_vehicle: &mut NbtCompound, data: &NbtCompound) {
        if self.has_waiting_ride()
            && !self.is_away_from_saved_position()
            && let Some(position) = saved_position(data)
            && let Some(NbtTag::Compound(ride)) = root_vehicle.child_tags.get_mut("Entity")
        {
            place_record(ride, position);
        }
    }

    pub(super) fn set_ride_waits(&self) {
        self.unread().ride_waits = true;
    }

    /// Whether the saved entity of this shoulder waits for its mod.
    pub(super) fn is_shoulder_taken(&self, side: usize) -> bool {
        let mut shoulders = NbtCompound::new();
        self.unread().root.write_into(&mut shoulders);
        shoulders.has(SHOULDER_KEYS[side])
    }
}

fn saved_position(nbt: &NbtCompound) -> Option<Vector3<f64>> {
    let [x, y, z] = nbt.get_list("Pos")? else {
        return None;
    };
    Some(Vector3::new(
        x.extract_double()?,
        y.extract_double()?,
        z.extract_double()?,
    ))
}
