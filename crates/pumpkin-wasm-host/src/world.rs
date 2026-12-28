use crate::LockIgnorePoison;
use crate::plugin::WasmPlugin;
use crate::pumpkin;
use crate::pumpkin::plugin::game_rules::{
    GameRule as WitGameRule, GameRuleValue as WitGameRuleValue,
};
use crate::state::ChunkBuffer;
use pumpkin_data::game_rules::{GameRule, GameRuleValue};
use pumpkin_plugin_host::world::{BiomeIndex, GeneratorBackend, World};
use std::path::Path;
use std::sync::{Arc, Mutex as StdMutex};

/// Converts between the game rule enums. The WIT order is the ABI of the built plugins, and
/// `GameRule` follows the vanilla registry order, so the rules that differ go by name.
macro_rules! convert_game_rule {
    ($rule:expr, $from:ident => $to:ident) => {
        match $rule {
            $from::CommandBlockOutput => $to::CommandBlockOutput,
            $from::CommandBlocksWork => $to::CommandBlocksWork,
            $from::SpawnMobs => $to::SpawnMobs,
            $from::SpawnMonsters => $to::SpawnMonsters,
            $from::SpawnPatrols => $to::SpawnPatrols,
            $from::SpawnPhantoms => $to::SpawnPhantoms,
            $from::SpawnWanderingTraders => $to::SpawnWanderingTraders,
            $from::SpawnWardens => $to::SpawnWardens,
            $from::SpawnerBlocksWork => $to::SpawnerBlocksWork,
            // SAFETY: both enums have the same variants, and the other ones have the same index.
            rule => unsafe { std::mem::transmute::<u8, $to>(rule as u8) },
        }
    };
}

impl From<WitGameRule> for GameRule {
    fn from(rule: WitGameRule) -> Self {
        convert_game_rule!(rule, WitGameRule => Self)
    }
}

pub(crate) fn to_wit_game_rule(rule: &GameRule) -> WitGameRule {
    convert_game_rule!(rule.clone(), GameRule => WitGameRule)
}

impl From<GameRuleValue<i64, bool>> for WitGameRuleValue {
    fn from(value: GameRuleValue<i64, bool>) -> Self {
        match value {
            GameRuleValue::Int(v) => Self::Int(v.clamp(i32::MIN as i64, i32::MAX as i64) as i32),
            GameRuleValue::Bool(v) => Self::Bool(v),
        }
    }
}

impl From<WitGameRuleValue> for GameRuleValue<i64, bool> {
    fn from(value: WitGameRuleValue) -> Self {
        match value {
            WitGameRuleValue::Int(v) => Self::Int(i64::from(v)),
            WitGameRuleValue::Bool(v) => Self::Bool(v),
        }
    }
}

impl From<pumpkin::plugin::particles::Particle>
    for Result<pumpkin_data::particle::Particle, String>
{
    fn from(particle: pumpkin::plugin::particles::Particle) -> Self {
        particle.try_into()
    }
}

impl TryFrom<pumpkin::plugin::particles::Particle> for pumpkin_data::particle::Particle {
    type Error = String;

    fn try_from(particle: pumpkin::plugin::particles::Particle) -> Result<Self, Self::Error> {
        Self::from_id(particle as u16)
            .ok_or_else(|| format!("Unknown particle ID: {}", particle as u16))
    }
}

impl From<pumpkin::plugin::sounds::Sound> for Result<pumpkin_data::sound::Sound, String> {
    fn from(sound: pumpkin::plugin::sounds::Sound) -> Self {
        sound.try_into()
    }
}

impl TryFrom<pumpkin::plugin::sounds::Sound> for pumpkin_data::sound::Sound {
    type Error = String;

    fn try_from(sound: pumpkin::plugin::sounds::Sound) -> Result<Self, Self::Error> {
        let index = sound as usize;
        Self::slice()
            .get(index)
            .copied()
            .ok_or_else(|| format!("Invalid sound index: {index}"))
    }
}

impl From<pumpkin::plugin::biomes::Biome> for BiomeIndex {
    fn from(biome: pumpkin::plugin::biomes::Biome) -> Self {
        Self::from_wit_index(biome as u8)
    }
}

impl From<BiomeIndex> for pumpkin::plugin::biomes::Biome {
    fn from(biome: BiomeIndex) -> Self {
        // SAFETY: `BiomeIndex` is constructed from a valid `Biome::ALL` index or `WitBiome`.
        unsafe { std::mem::transmute::<u8, Self>(biome.raw_index()) }
    }
}

struct ProtoChunkRestore<'a> {
    target: &'a mut pumpkin_world::ProtoChunk,
    source: Arc<StdMutex<pumpkin_world::ProtoChunk>>,
}

impl Drop for ProtoChunkRestore<'_> {
    fn drop(&mut self) {
        let mut source = self.source.lock_ignore_poison();
        std::mem::swap(self.target, &mut source);
    }
}

#[derive(Clone)]
pub struct WasmChunkGenerator {
    pub generator_id: u32,
    pub plugin: Arc<WasmPlugin>,
    pub dimension: pumpkin_data::dimension::Dimension,
    pub seed: u64,
    pub server: Arc<pumpkin_core::server::Server>,
}

impl WasmChunkGenerator {
    fn invoke_phase(
        &self,
        phase: pumpkin::plugin::world::GenerationPhase,
        proto_chunk: &mut pumpkin_world::ProtoChunk,
    ) {
        let x = proto_chunk.x;
        let z = proto_chunk.z;
        let min_y = proto_chunk.bottom_y() as i32;
        let height = proto_chunk.height() as u32;
        let placeholder_generator =
            pumpkin_world::generation::generator::WorldGenerator::Custom(Arc::new(self.clone()));
        let placeholder = pumpkin_world::ProtoChunk::new(x, z, &placeholder_generator);
        let owned_proto_chunk = std::mem::replace(proto_chunk, placeholder);
        let shared_proto_chunk = Arc::new(StdMutex::new(owned_proto_chunk));
        let _restore = ProtoChunkRestore {
            target: proto_chunk,
            source: Arc::clone(&shared_proto_chunk),
        };
        let chunk_buffer = ChunkBuffer {
            x,
            z,
            min_y,
            height,
            proto_chunk: Arc::clone(&shared_proto_chunk),
        };

        let plugin = Arc::clone(&self.plugin);
        let generator_id = self.generator_id;
        let run = async {
            let result = self
                .plugin
                .store
                .call_guest(move |mut guest| {
                    Box::pin(async move {
                        let buffer_resource =
                            guest.with(|mut store| store.data_mut().add(chunk_buffer))?;
                        // The guest owns the buffer once lowered, including its destruction.
                        plugin
                            .instance::<crate::Plugin>()
                            .call_handle_generate_phase(
                                &mut guest,
                                generator_id,
                                phase,
                                buffer_resource,
                            )
                            .await
                    })
                })
                .await;
            if let Err(error) = result {
                panic!("Wasm chunk generation phase failed for generator {generator_id}: {error}");
            }
        };

        // Tokio runtime probably won't be available since chunk gen happens on rayon
        if tokio::runtime::Handle::try_current().is_ok() {
            tokio::task::block_in_place(|| {
                self.server.runtime.block_on(run);
            });
        } else {
            self.server.runtime.block_on(run);
        }
    }
}

impl pumpkin_world::generation::generator::CustomChunkGenerator for WasmChunkGenerator {
    fn dimension(&self) -> &pumpkin_data::dimension::Dimension {
        &self.dimension
    }

    fn seed(&self) -> u64 {
        self.seed
    }

    fn step_to_biomes(&self, chunk: &mut pumpkin_world::ProtoChunk) {
        self.invoke_phase(pumpkin::plugin::world::GenerationPhase::Biomes, chunk);
        chunk.stage = pumpkin_world::chunk_system::StagedChunkEnum::Biomes;
    }

    fn step_to_noise(&self, chunk: &mut pumpkin_world::ProtoChunk) {
        self.invoke_phase(pumpkin::plugin::world::GenerationPhase::Noise, chunk);
        chunk.stage = pumpkin_world::chunk_system::StagedChunkEnum::Noise;
    }

    fn step_to_surface(&self, chunk: &mut pumpkin_world::ProtoChunk) {
        self.invoke_phase(pumpkin::plugin::world::GenerationPhase::Surface, chunk);
        chunk.stage = pumpkin_world::chunk_system::StagedChunkEnum::Surface;
    }

    fn step_to_carvers(&self, chunk: &mut pumpkin_world::ProtoChunk) {
        chunk.stage = pumpkin_world::chunk_system::StagedChunkEnum::Carvers;
    }

    fn step_to_features(
        &self,
        cache: &mut pumpkin_world::chunk_system::generation_cache::Cache,
        _block_registry: &dyn pumpkin_world::world::WorldPortalExt,
    ) {
        let mid = ((cache.size * cache.size) >> 1) as usize;
        let chunk = cache.chunks[mid].get_proto_chunk_mut();
        self.invoke_phase(pumpkin::plugin::world::GenerationPhase::Features, chunk);
        chunk.stage = pumpkin_world::chunk_system::StagedChunkEnum::Features;
    }
}

impl GeneratorBackend for WasmPlugin {
    fn callback(
        self: Arc<Self>,
        world: &World,
        server: Arc<pumpkin_core::server::Server>,
        generator_id: u32,
    ) -> Arc<dyn pumpkin_world::generation::generator::CustomChunkGenerator> {
        Arc::new(WasmChunkGenerator {
            generator_id,
            plugin: self,
            dimension: world.dimension.clone(),
            seed: world.level.seed.0,
            server,
        })
    }

    fn compile(
        &self,
        bytes: &[u8],
        dimension: pumpkin_data::dimension::Dimension,
        seed: u64,
        config: Vec<u8>,
        cache_dir: Option<&Path>,
    ) -> Result<Arc<dyn pumpkin_world::generation::generator::CustomChunkGenerator>, String> {
        let worker = crate::worldgen_worker::SyncWasmWorldgen::new(
            bytes, dimension, seed, config, cache_dir,
        )
        .map_err(|err| err.to_string())?;
        Ok(Arc::new(worker))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wit_game_rules_match_internal_game_rules() {
        for rule in GameRule::all() {
            let wit = to_wit_game_rule(rule);
            let wit_name = format!("{wit:?}");
            assert_eq!(
                wit_name.rsplit("::").next(),
                Some(format!("{rule:?}").as_str()),
                "{rule:?}"
            );
            assert_eq!(&GameRule::from(wit), rule);
        }
    }

    #[test]
    fn wit_particle_ids_match_internal_particle_ids() {
        let cases = [
            (
                pumpkin::plugin::particles::Particle::AngryVillager,
                pumpkin_data::particle::Particle::AngryVillager,
            ),
            (
                pumpkin::plugin::particles::Particle::HappyVillager,
                pumpkin_data::particle::Particle::HappyVillager,
            ),
            (
                pumpkin::plugin::particles::Particle::SulfurCubeGoo,
                pumpkin_data::particle::Particle::SulfurCubeGoo,
            ),
        ];

        for (wit, internal) in cases {
            assert_eq!(
                pumpkin_data::particle::Particle::try_from(wit).ok(),
                Some(internal)
            );
        }
    }

    #[test]
    fn wit_sounds_match_internal_sounds() {
        let cases = [
            (
                pumpkin::plugin::sounds::Sound::EntityAllayAmbientWithItem,
                pumpkin_data::sound::Sound::EntityAllayAmbientWithItem,
            ),
            (
                pumpkin::plugin::sounds::Sound::EntityExperienceOrbPickup,
                pumpkin_data::sound::Sound::EntityExperienceOrbPickup,
            ),
            (
                pumpkin::plugin::sounds::Sound::MusicDisc11,
                pumpkin_data::sound::Sound::MusicDisc11,
            ),
            (
                pumpkin::plugin::sounds::Sound::BlockRedShrubPlace,
                pumpkin_data::sound::Sound::BlockRedShrubPlace,
            ),
        ];

        for (wit, internal) in cases {
            assert_eq!(
                pumpkin_data::sound::Sound::try_from(wit).ok(),
                Some(internal)
            );
        }
    }
}
