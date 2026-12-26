#![allow(clippy::print_stdout, clippy::needless_pass_by_value)]

use crate::chunk_system::{
    chunk_state::{Chunk, StagedChunkEnum},
    generation_cache::SurfaceBiomeNeighborhood,
};
use crate::generation::{
    biome_coords, generator::WorldGenerator, get_world_gen, proto_chunk::ProtoChunk,
};
use pumpkin_data::dimension::Dimension;
use pumpkin_util::world_seed::Seed;

use super::surface_biomes;

#[test]
fn terrain_biome_lookup_crosses_chunk_boundary() {
    use pumpkin_data::chunk::Biome;

    let seed = Seed(1_786_192_857_164_469_025);
    let world_gen = get_world_gen(seed, Dimension::OVERWORLD, false, Vec::new(), String::new());
    let WorldGenerator::Noise(generator) = &*world_gen else {
        unreachable!()
    };

    let mut north = ProtoChunk::new(84, 599, &world_gen);
    let mut south = ProtoChunk::new(84, 600, &world_gen);
    north.step_to_biomes(generator);
    south.step_to_biomes(generator);

    // Biome zoom selects absolute quart (338, 17, 2399) on both sides of z=9600.
    // Vanilla resolves that quart through the owning chunk. It must not wrap the quart
    // coordinate into the chunk whose surface is currently being generated.
    let expected = north.get_biome_id(338, 17, 2399);
    assert_eq!(expected, Biome::SAVANNA.id);
    assert_eq!(north.get_terrain_gen_biome_id(1354, 68, 9599), expected);

    let mut surface_biomes = SurfaceBiomeNeighborhood::new(south.x, south.z);
    for chunk_x in south.x - 1..=south.x + 1 {
        for chunk_z in south.z - 1..=south.z + 1 {
            let mut chunk = ProtoChunk::new(chunk_x, chunk_z, &world_gen);
            chunk.step_to_biomes(generator);
            if (chunk_x, chunk_z) == (north.x, north.z) {
                // Make stored authority observably differ from a fresh biome-source sample.
                let index = chunk.local_biome_pos_to_biome_index(
                    338i32.rem_euclid(4),
                    17 - biome_coords::from_block(chunk.bottom_y() as i32),
                    2399i32.rem_euclid(4),
                );
                chunk.flat_biome_map[index] = Biome::DESERT.id;
            }
            assert!(surface_biomes.push_chunk(&Chunk::Proto(Box::new(chunk))));
        }
    }
    assert_eq!(
        south.get_terrain_gen_biome_id_from_neighborhood(&surface_biomes, 1354, 68, 9600),
        Some(Biome::DESERT.id)
    );
}

#[test]
fn generation_cache_resolves_blended_biome_through_owning_chunk() {
    use crate::chunk_system::{Chunk, generation_cache::Cache};
    use crate::generation::proto_chunk::GenerationCache;
    use pumpkin_data::chunk::Biome;

    let seed = Seed(1_786_192_857_164_469_025);
    let world_gen = get_world_gen(seed, Dimension::OVERWORLD, false, Vec::new(), String::new());
    let WorldGenerator::Noise(generator) = &*world_gen else {
        unreachable!()
    };

    let mut cache = Cache::new(83, 599, 3);
    for chunk_x in 83..=85 {
        for chunk_z in 599..=601 {
            let mut chunk = ProtoChunk::new(chunk_x, chunk_z, &world_gen);
            chunk.step_to_biomes(generator);
            cache.chunks.push(Chunk::Proto(Box::new(chunk)));
        }
    }

    assert_eq!(
        cache.get_biome_for_terrain_gen(1354, 68, 9600).id,
        Biome::SAVANNA.id
    );
}

/// Verifies that references use the structure selected for the shared Nether start.
#[test]
fn nether_complex_references_use_selected_structure() {
    use crate::generation::structure::placement::get_structure_chunk_in_region;
    use pumpkin_data::structures::{StructureKeys, StructurePlacementType, StructureSet};

    let seed = Seed(0);
    let world_gen = get_world_gen(
        seed,
        Dimension::THE_NETHER,
        false,
        Vec::new(),
        String::new(),
    );
    let WorldGenerator::Noise(generator) = &*world_gen else {
        unreachable!()
    };
    let set = &StructureSet::NETHER_COMPLEXES;
    let StructurePlacementType::RandomSpread(spread) = &set.placement.placement_type else {
        unreachable!()
    };

    for region_x in 0..8 {
        for region_z in 0..8 {
            let (chunk_x, chunk_z) = get_structure_chunk_in_region(
                spread,
                seed.0 as i64,
                region_x,
                region_z,
                set.placement.salt,
            );
            let mut proto = ProtoChunk::new(chunk_x, chunk_z, &world_gen);
            proto.step_to_biomes(generator);
            proto.set_structure_starts(generator);

            if !proto.has_structure(StructureKeys::BastionRemnant) {
                continue;
            }

            proto.set_structure_references(generator);
            assert!(proto.has_structure(StructureKeys::BastionRemnant));
            assert!(!proto.has_structure(StructureKeys::Fortress));
            return;
        }
    }

    panic!("no bastion remnant start found in sampled nether complex regions");
}

/// Verifies that structure references survive a partial-generation round trip.
#[test]
fn structure_references_are_rebuilt_when_resuming_generation() {
    use crate::chunk_system::chunk_state::Chunk;
    use pumpkin_config::lighting::LightingEngineConfig;
    use pumpkin_data::structures::StructureKeys;

    let seed = Seed(1_782_124_772_053_846_960);
    let world_gen = get_world_gen(seed, Dimension::OVERWORLD, false, Vec::new(), String::new());
    let WorldGenerator::Noise(generator) = &*world_gen else {
        unreachable!()
    };

    // This chunk contains the far edge of a monument starting at (-553, 173).
    let mut proto = ProtoChunk::new(-553, 174, &world_gen);
    proto.step_to_biomes(generator);
    proto.set_structure_starts(generator);
    proto.set_structure_references(generator);
    assert!(proto.has_structure(StructureKeys::Monument));

    let mut staged = Chunk::Proto(Box::new(proto));
    staged.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
    let Chunk::Level(chunk_data) = staged else {
        unreachable!()
    };

    let resumed = ProtoChunk::from_chunk_data(&chunk_data, &world_gen);
    assert_eq!(resumed.stage, StagedChunkEnum::StructureReferences);
    assert!(resumed.has_structure(StructureKeys::Monument));
}

#[test]
fn pump_resume_preserves_worker_progress_and_queued_entities() {
    use crate::chunk::ChunkData;
    use pumpkin_config::lighting::LightingEngineConfig;
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_util::math::vector2::Vector2;

    let generator = get_world_gen(
        Seed(0),
        Dimension::OVERWORLD,
        false,
        Vec::new(),
        String::new(),
    );
    for stage in [
        StagedChunkEnum::Noise,
        StagedChunkEnum::Surface,
        StagedChunkEnum::Carvers,
        StagedChunkEnum::Features,
    ] {
        let mut proto = ProtoChunk::new(2, -1, &generator);
        proto.stage = stage;
        let mut entity = NbtCompound::new();
        entity.put_string("id", "minecraft:sheep".into());
        proto.add_structure_entity(entity.clone());
        // A template placed without `finalizeEntities` keeps its flag through the save.
        let mut template_entity = NbtCompound::new();
        template_entity.put_string("id", "minecraft:villager".into());
        proto.add_template_entity(template_entity.clone(), false);
        let mut chunk = Chunk::Proto(Box::new(proto));
        chunk.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
        let Chunk::Level(data) = chunk else {
            unreachable!()
        };
        let bytes = data.internal_to_pump_bytes().unwrap();
        let loaded = ChunkData::internal_from_pump_bytes(&bytes, Vector2::new(2, -1)).unwrap();
        let mut resumed = ProtoChunk::from_chunk_data(&loaded, &generator);
        assert_eq!(resumed.stage, stage);
        let mut queued = resumed.take_pending_structure_entities();
        let uuids = queued.iter_mut().map(|(nbt, _)| {
            let uuid = nbt.get_uuid("UUID");
            nbt.child_tags.remove("UUID");
            uuid.expect("a saved entity has a UUID")
        });
        let uuids: Vec<_> = uuids.collect();
        assert_ne!(uuids[0], uuids[1]);
        assert_eq!(
            queued,
            [(entity.clone(), true), (template_entity.clone(), false)]
        );
        assert!(!resumed.preserved_tags.child_tags.contains_key("entities"));
        assert!(
            !resumed
                .preserved_tags
                .child_tags
                .contains_key("PumpkinEntityFinalize")
        );
    }
}

/// The blocks that differ between a chunk that never unloaded and one that a server before 26.4
/// saved at `stage`, both finished up to the carvers. That server wrote the noise, surface and
/// carver stages as `terrain`, with no marker.
fn blocks_lost_by_a_26_3_resume(stage: StagedChunkEnum) -> Vec<(i32, i32, usize)> {
    use crate::chunk::ChunkData;
    use crate::generation::proto_chunk::GenerationCache;
    use pumpkin_config::lighting::LightingEngineConfig;
    use pumpkin_data::Block;
    use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};

    let world_gen = get_world_gen(
        Seed(0),
        Dimension::OVERWORLD,
        false,
        Vec::new(),
        String::new(),
    );
    let WorldGenerator::Noise(generator) = &*world_gen else {
        unreachable!()
    };
    let finish = |chunk: &mut ProtoChunk, stage: StagedChunkEnum, x: i32, z: i32| {
        if chunk.stage == StagedChunkEnum::Noise && stage > StagedChunkEnum::Noise {
            chunk.step_to_surface(generator, &surface_biomes(&world_gen, x, z));
        }
        if chunk.stage == StagedChunkEnum::Surface && stage > StagedChunkEnum::Surface {
            chunk.step_to_carvers(generator);
        }
    };
    let mut lost = Vec::new();
    for (x, z) in [(0, 0), (1, 0), (2, 0), (3, 0), (0, 5), (7, 9)] {
        let until_stage = || {
            let mut chunk = ProtoChunk::new(x, z, &world_gen);
            chunk.step_to_biomes(generator);
            chunk.set_structure_starts(generator);
            chunk.set_structure_references(generator);
            chunk.step_to_noise(generator);
            finish(&mut chunk, stage, x, z);
            if stage == StagedChunkEnum::Carvers {
                // Features of the neighbours: blobs in the stone and in the deepslate.
                for y in [-40, -20, 20, 40] {
                    for (bx, bz) in [(3, 4), (12, 9)] {
                        let pos = Vector3::new(x * 16 + bx, y, z * 16 + bz);
                        let block = GenerationCache::get_block_state(&chunk, &pos).to_block_id();
                        if block == Block::STONE.id || block == Block::DEEPSLATE.id {
                            chunk.set_block_state(pos.x, y, pos.z, Block::TUFF.default_state);
                        }
                    }
                }
            }
            chunk
        };
        let mut never_unloaded = until_stage();
        finish(&mut never_unloaded, StagedChunkEnum::Carvers, x, z);

        let mut saved = Chunk::Proto(Box::new(until_stage()));
        saved.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
        let Chunk::Level(saved) = saved else {
            unreachable!()
        };
        saved
            .preserved_tags
            .lock()
            .unwrap()
            .child_tags
            .remove("PumpkinTerrainStage");
        let bytes = saved.internal_to_bytes().unwrap();
        let loaded = ChunkData::internal_from_bytes(&bytes, Vector2::new(x, z)).unwrap();
        let mut resumed = ProtoChunk::from_chunk_data(&loaded, &world_gen);
        finish(&mut resumed, StagedChunkEnum::Carvers, x, z);

        let mut different = 0;
        for bx in 0..16 {
            for y in -64..320 {
                for bz in 0..16 {
                    let pos = Vector3::new(x * 16 + bx, y, z * 16 + bz);
                    if GenerationCache::get_block_state(&resumed, &pos)
                        != GenerationCache::get_block_state(&never_unloaded, &pos)
                    {
                        different += 1;
                    }
                }
            }
        }
        if different > 0 {
            lost.push((x, z, different));
        }
    }
    lost
}

#[test]
fn a_26_3_noise_chunk_still_gets_its_surface_and_carvers() {
    assert_eq!(blocks_lost_by_a_26_3_resume(StagedChunkEnum::Noise), []);
}

#[test]
fn a_26_3_surface_chunk_still_gets_its_carvers() {
    assert_eq!(blocks_lost_by_a_26_3_resume(StagedChunkEnum::Surface), []);
}

#[test]
fn a_26_3_carved_chunk_keeps_the_features_of_its_neighbours() {
    assert_eq!(blocks_lost_by_a_26_3_resume(StagedChunkEnum::Carvers), []);
}

#[test]
fn block_entities_survive_chunk_data_resume() {
    use crate::chunk_system::chunk_state::Chunk;
    use pumpkin_config::lighting::LightingEngineConfig;
    use pumpkin_nbt::compound::NbtCompound;

    let seed = Seed(4242);
    let world_gen = get_world_gen(seed, Dimension::OVERWORLD, false, Vec::new(), String::new());

    let mut proto = ProtoChunk::new(3, -2, &world_gen);
    proto.set_block_state(49, 64, -31, pumpkin_data::Block::CHEST.default_state);
    let mut chest = NbtCompound::new();
    chest.put_string("id", "minecraft:chest".to_string());
    chest.put_int("x", 49);
    chest.put_int("y", 64);
    chest.put_int("z", -31);
    proto.add_block_entity(chest);

    let mut staged = Chunk::Proto(Box::new(proto));
    staged.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
    let Chunk::Level(chunk_data) = staged else {
        unreachable!()
    };

    let resumed = ProtoChunk::from_chunk_data(&chunk_data, &world_gen);
    assert_eq!(resumed.pending_block_entities.len(), 1);
    assert_eq!(
        resumed.pending_block_entities[0].get_string("id"),
        Some("minecraft:chest")
    );

    let mut staged_again = Chunk::Proto(Box::new(resumed));
    staged_again.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
    let Chunk::Level(chunk_again) = staged_again else {
        unreachable!()
    };
    assert_eq!(chunk_again.pending_block_entities.lock().unwrap().len(), 1);
}

// A loaded chunk that needs relighting is demoted to a proto chunk and rebuilt. The root
// tags Pumpkin does not model must come back out of that round trip.
#[test]
fn preserved_tags_survive_chunk_data_resume() {
    use crate::chunk_system::chunk_state::Chunk;
    use pumpkin_config::lighting::LightingEngineConfig;
    use pumpkin_nbt::tag::NbtTag;

    let seed = Seed(4242);
    let world_gen = get_world_gen(seed, Dimension::OVERWORLD, false, Vec::new(), String::new());

    let mut staged = Chunk::Proto(Box::new(ProtoChunk::new(3, -2, &world_gen)));
    staged.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
    let Chunk::Level(chunk_data) = staged else {
        unreachable!()
    };
    let carving_mask = NbtTag::ByteArray(vec![1i8, 2, 3].into_boxed_slice());
    chunk_data
        .preserved_tags
        .lock()
        .unwrap()
        .put("carving_mask", carving_mask.clone());

    let resumed = ProtoChunk::from_chunk_data(&chunk_data, &world_gen);
    let mut staged_again = Chunk::Proto(Box::new(resumed));
    staged_again.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
    let Chunk::Level(chunk_again) = staged_again else {
        unreachable!()
    };
    assert_eq!(
        chunk_again
            .preserved_tags
            .lock()
            .unwrap()
            .get("carving_mask"),
        Some(&carving_mask)
    );
}

// Regression test for transposed heightmaps during Noise-stage chunk resume.
// Flat terrain cannot expose this bug, so use a sloped chunk.
#[test]
fn heightmap_roundtrip_through_chunk_data_resume() {
    use crate::chunk_system::chunk_state::Chunk;
    use pumpkin_config::lighting::LightingEngineConfig;
    use pumpkin_util::math::vector3::Vector3;

    let seed = Seed(1779920288596261407);
    let (cx, cz) = (67i32, 63i32);
    let world_gen = get_world_gen(seed, Dimension::OVERWORLD, false, Vec::new(), String::new());
    let WorldGenerator::Noise(generator) = &*world_gen else {
        unreachable!()
    };

    let mut proto = ProtoChunk::new(cx, cz, &world_gen);
    proto.step_to_biomes(generator);
    proto.set_structure_starts(generator);
    proto.set_structure_references(generator);
    proto.step_to_noise(generator);

    let mut expected_heights = [[0i32; 16]; 16];
    for z in 0..16i32 {
        for x in 0..16i32 {
            expected_heights[z as usize][x as usize] = proto.top_block_height_exclusive(x, z);
        }
    }

    let mut staged = Chunk::Proto(Box::new(proto));
    staged.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
    let Chunk::Level(chunk_data) = staged else {
        unreachable!()
    };
    assert_eq!(chunk_data.status, pumpkin_data::chunk::ChunkStatus::Terrain);

    let mut resumed = ProtoChunk::from_chunk_data(&chunk_data, &world_gen);
    assert_eq!(resumed.stage, StagedChunkEnum::Noise);

    let mut height_mismatches = 0;
    for z in 0..16i32 {
        for x in 0..16i32 {
            let expected = expected_heights[z as usize][x as usize];
            let got = resumed.top_block_height_exclusive(x, z);
            if got != expected {
                height_mismatches += 1;
            }
        }
    }
    assert_eq!(
        height_mismatches, 0,
        "heightmap corrupted by save/load roundtrip (transposed or lost)"
    );

    let surface_biomes = surface_biomes(&world_gen, cx, cz);
    resumed.step_to_surface(generator, &surface_biomes);

    let mut fresh = ProtoChunk::new(cx, cz, &world_gen);
    fresh.step_to_biomes(generator);
    fresh.set_structure_starts(generator);
    fresh.set_structure_references(generator);
    fresh.step_to_noise(generator);
    fresh.step_to_surface(generator, &surface_biomes);

    let bottom = fresh.bottom_y() as i32;
    let top = bottom + fresh.height() as i32;
    let mut surface_mismatches = 0;
    for lz in 0..16i32 {
        for lx in 0..16i32 {
            let (wx, wz) = (cx * 16 + lx, cz * 16 + lz);
            for y in (bottom..top).rev() {
                let f = fresh.get_block_state(&Vector3::new(wx, y, wz)).to_state();
                if f.is_air() || f.is_liquid() {
                    continue;
                }
                let r = resumed.get_block_state(&Vector3::new(wx, y, wz)).to_state();
                if f.id != r.id {
                    surface_mismatches += 1;
                }
                break;
            }
        }
    }
    assert_eq!(
        surface_mismatches, 0,
        "resumed chunk surface differs from uninterrupted generation (stone-trail bug)"
    );
}

// Guards the bulk block copy in `from_chunk_data`. The ocean floor heightmap is not saved,
// so an ocean chunk (floor below the water surface) shows whether it is rebuilt correctly.
#[test]
fn blocks_and_ocean_floor_survive_chunk_data_resume() {
    use pumpkin_config::lighting::LightingEngineConfig;

    let seed = Seed(1_782_124_772_053_846_960);
    let world_gen = get_world_gen(seed, Dimension::OVERWORLD, false, Vec::new(), String::new());
    let WorldGenerator::Noise(generator) = &*world_gen else {
        unreachable!()
    };

    let mut proto = ProtoChunk::new(-553, 174, &world_gen);
    proto.step_to_biomes(generator);
    proto.set_structure_starts(generator);
    proto.set_structure_references(generator);
    proto.step_to_noise(generator);
    assert_ne!(
        proto.flat_ocean_floor_height_map, proto.flat_surface_height_map,
        "test chunk must have water above its ocean floor"
    );

    let height = i32::from(proto.height());
    let expected_ocean_floor = proto.flat_ocean_floor_height_map;
    let mut expected_blocks = Vec::with_capacity((height * 256) as usize);
    for x in 0..16 {
        for y in 0..height {
            for z in 0..16 {
                expected_blocks.push(proto.get_block_state_raw(x, y, z));
            }
        }
    }

    let mut staged = Chunk::Proto(Box::new(proto));
    staged.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
    let Chunk::Level(chunk_data) = staged else {
        unreachable!()
    };
    let resumed = ProtoChunk::from_chunk_data(&chunk_data, &world_gen);

    let mut resumed_blocks = Vec::with_capacity(expected_blocks.len());
    for x in 0..16 {
        for y in 0..height {
            for z in 0..16 {
                resumed_blocks.push(resumed.get_block_state_raw(x, y, z));
            }
        }
    }
    assert!(
        resumed_blocks == expected_blocks,
        "blocks changed in the round trip"
    );
    assert_eq!(resumed.flat_ocean_floor_height_map, expected_ocean_floor);
}

/// The relight downgrade turns a full chunk back into a proto chunk: the plugin data of the
/// chunk survives it and the promotion that follows.
#[test]
fn custom_data_survives_chunk_data_resume() {
    use crate::chunk_system::chunk_state::Chunk;
    use pumpkin_config::lighting::LightingEngineConfig;

    let world_gen = get_world_gen(
        Seed(4242),
        Dimension::OVERWORLD,
        false,
        Vec::new(),
        String::new(),
    );
    let mut staged = Chunk::Proto(Box::new(ProtoChunk::new(1, 1, &world_gen)));
    staged.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
    let Chunk::Level(chunk_data) = staged else {
        unreachable!()
    };
    chunk_data.custom_data.lock().unwrap().put_int("plugin", 7);

    let resumed = ProtoChunk::from_chunk_data(&chunk_data, &world_gen);
    let mut staged_again = Chunk::Proto(Box::new(resumed));
    staged_again.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
    let Chunk::Level(chunk_again) = staged_again else {
        unreachable!()
    };
    assert_eq!(
        chunk_again.custom_data.lock().unwrap().get_int("plugin"),
        Some(7)
    );
}

/// `SerializableChunkData` reads the attachments into the proto chunk and `LevelChunk` takes
/// them from it: the relight downgrade keeps the attachments of a chunk.
#[test]
fn attachments_survive_chunk_data_resume() {
    use crate::{attachments::new_cell, chunk_system::chunk_state::Chunk};
    use pumpkin_config::lighting::LightingEngineConfig;

    let world_gen = get_world_gen(
        Seed(4242),
        Dimension::OVERWORLD,
        false,
        Vec::new(),
        String::new(),
    );
    let mut staged = Chunk::Proto(Box::new(ProtoChunk::new(2, 2, &world_gen)));
    staged.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
    let Chunk::Level(chunk_data) = staged else {
        unreachable!()
    };
    chunk_data
        .attachments
        .lock()
        .get_or_insert_with(Box::default)
        .insert(4, new_cell(Box::new(9i32)));
    // An entry that no type reads, which a save keeps.
    chunk_data
        .attachments
        .keep_saved(&pumpkin_nbt::tag::NbtTag::Int(7));

    let resumed = ProtoChunk::from_chunk_data(&chunk_data, &world_gen);
    let mut staged_again = Chunk::Proto(Box::new(resumed));
    staged_again.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
    let Chunk::Level(chunk_again) = staged_again else {
        unreachable!()
    };
    let cell = chunk_again.attachments.cell(4).unwrap();
    assert_eq!(cell.lock().unwrap().downcast_ref::<i32>(), Some(&9));
    assert_eq!(
        chunk_again.attachments.saved(None),
        Some(pumpkin_nbt::tag::NbtTag::Int(7))
    );
}

/// Vanilla `SerializableChunkData` writes `block_ticks` and `fluid_ticks` of a proto chunk
/// (`ProtoChunkTicks`), and `ProtoChunk.unpackTicks` reads them back. A chunk that resumes
/// generation from disk keeps the ticks of its earlier stages, in both chunk formats.
#[test]
fn scheduled_ticks_survive_chunk_data_resume() {
    use crate::chunk::ChunkData;
    use crate::chunk::format::anvil::SingleChunkDataSerializer;
    use crate::chunk_system::chunk_state::Chunk;
    use pumpkin_config::lighting::LightingEngineConfig;
    use pumpkin_data::{Block, fluid::Fluid};
    use pumpkin_util::math::{position::BlockPos, vector2::Vector2};

    let world_gen = get_world_gen(
        Seed(4242),
        Dimension::OVERWORLD,
        false,
        Vec::new(),
        String::new(),
    );
    let mut proto = ProtoChunk::new(2, 3, &world_gen);
    proto.stage = StagedChunkEnum::Features;
    // Two block ticks and two fluid ticks, in the order they were scheduled in.
    proto.schedule_block_tick(33, 70, 49, &Block::REDSTONE_LAMP);
    proto.schedule_block_tick(34, 70, 49, &Block::REDSTONE_TORCH);
    proto.schedule_fluid_tick(35, 71, 50, &Fluid::WATER);
    proto.schedule_fluid_tick(36, 71, 50, &Fluid::LAVA);
    let mut staged = Chunk::Proto(Box::new(proto));
    staged.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
    let Chunk::Level(saved) = staged else {
        unreachable!()
    };

    let pos = Vector2::new(2, 3);
    let formats = [
        (
            "chunk file",
            ChunkData::from_bytes(&saved.to_bytes().unwrap(), pos).unwrap(),
        ),
        (
            "pump file",
            ChunkData::internal_from_pump_bytes(&saved.internal_to_pump_bytes().unwrap(), pos)
                .unwrap(),
        ),
    ];
    for (format, loaded) in formats {
        let mut staged = Chunk::Proto(Box::new(ProtoChunk::from_chunk_data(&loaded, &world_gen)));
        staged.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
        let Chunk::Level(resumed) = staged else {
            unreachable!()
        };
        let blocks: Vec<_> = resumed
            .block_ticks
            .to_vec()
            .iter()
            .map(|tick| (tick.position, tick.value.id))
            .collect();
        assert_eq!(
            blocks,
            [
                (BlockPos::new(33, 70, 49), Block::REDSTONE_LAMP.id),
                (BlockPos::new(34, 70, 49), Block::REDSTONE_TORCH.id),
            ],
            "{format}: block ticks"
        );
        let fluids: Vec<_> = resumed
            .fluid_ticks
            .to_vec()
            .iter()
            .map(|tick| (tick.position, tick.value.id))
            .collect();
        assert_eq!(
            fluids,
            [
                (BlockPos::new(35, 71, 50), Fluid::WATER.id),
                (BlockPos::new(36, 71, 50), Fluid::LAVA.id),
            ],
            "{format}: fluid ticks"
        );
    }
}
