import java.lang.reflect.InvocationHandler;
import java.lang.reflect.Proxy;
import java.util.ArrayList;
import java.util.List;
import net.minecraft.SharedConstants;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Holder;
import net.minecraft.core.HolderLookup;
import net.minecraft.core.LayeredRegistryAccess;
import net.minecraft.core.Registry;
import net.minecraft.core.RegistryAccess;
import net.minecraft.core.registries.Registries;
import net.minecraft.resources.Identifier;
import net.minecraft.resources.RegistryDataLoader;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.Bootstrap;
import net.minecraft.server.RegistryLayer;
import net.minecraft.server.packs.PackType;
import net.minecraft.server.packs.repository.PackRepository;
import net.minecraft.server.packs.repository.ServerPacksSource;
import net.minecraft.server.packs.resources.MultiPackResourceManager;
import net.minecraft.tags.TagLoader;
import net.minecraft.util.RandomSource;
import net.minecraft.util.Util;
import net.minecraft.world.flag.FeatureFlags;
import net.minecraft.world.level.ChunkPos;
import net.minecraft.world.level.LevelHeightAccessor;
import net.minecraft.world.level.WorldGenLevel;
import net.minecraft.world.level.biome.Biome;
import net.minecraft.world.level.biome.Biomes;
import net.minecraft.world.level.biome.FixedBiomeSource;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.chunk.ChunkGenerator;
import net.minecraft.world.level.chunk.PalettedContainerFactory;
import net.minecraft.world.level.chunk.ProtoChunk;
import net.minecraft.world.level.chunk.UpgradeData;
import net.minecraft.world.level.dimension.BuiltinDimensionTypes;
import net.minecraft.world.level.levelgen.NoiseBasedChunkGenerator;
import net.minecraft.world.level.levelgen.NoiseGeneratorSettings;
import net.minecraft.world.level.levelgen.XoroshiroRandomSource;
import net.minecraft.world.level.levelgen.feature.Feature;
import net.minecraft.world.level.levelgen.feature.SimpleRandomSelectorFeature;
import net.minecraft.world.level.levelgen.placement.FeaturePlacer;
import net.minecraft.world.level.levelgen.placement.PlacedFeature;

/// Runs a vanilla feature on the classes and the data pack of the server jar on the class path and
/// prints the blocks it changes, in the format of the `testdata/` files of pumpkin-world. See
/// README.md.
public class FeatureOracle {
    static final int MIN_Y = -64;
    static final int HEIGHT = 384;
    static final int SEA_LEVEL = 63;

    enum World {
        DESERT, CAVE, DEEP_DARK, OCEAN, WATER, RIVER, BEACH, HILLS;

        /// The top block of the uneven world: every second chunk is higher. The other worlds are flat.
        static int hillTop(int x, int z) {
            return 64 + Math.floorMod(x + 2 * z, 7) + 3 * Math.floorMod(x >> 4, 2);
        }

        BlockState state(int x, int y, int z) {
            return state(this == HILLS ? y - hillTop(x, z) + 63 : y);
        }

        BlockState state(int y) {
            return switch (this) {
                case DESERT -> y <= 63 ? Blocks.SAND.defaultBlockState() : Blocks.AIR.defaultBlockState();
                case CAVE -> y >= 60 && y <= 72 ? Blocks.AIR.defaultBlockState() : Blocks.STONE.defaultBlockState();
                case DEEP_DARK -> y >= -30 && y <= -20 ? Blocks.AIR.defaultBlockState() : Blocks.DEEPSLATE.defaultBlockState();
                case OCEAN -> y <= 50 ? Blocks.SAND.defaultBlockState() : y <= 62 ? Blocks.WATER.defaultBlockState() : Blocks.AIR.defaultBlockState();
                case RIVER -> y <= 50 ? Blocks.DIRT.defaultBlockState() : y <= 62 ? Blocks.WATER.defaultBlockState() : Blocks.AIR.defaultBlockState();
                case BEACH, HILLS -> y <= 60 ? Blocks.STONE.defaultBlockState() : y <= 63 ? Blocks.SAND.defaultBlockState() : Blocks.AIR.defaultBlockState();
                case WATER -> y >= 50 && y < 80 ? Blocks.WATER.defaultBlockState() : Blocks.AIR.defaultBlockState();
            };
        }
    }

    static RegistryAccess.Frozen registries;
    static MultiPackResourceManager resources;
    static net.minecraft.server.level.ServerLevel serverLevel;
    /// The random of `WorldGenLevel.getRandom` when a mode sets one.
    static RandomSource regionRandom;
    /// The entities that `addFreshEntity` received since the last `structureLoot`.
    static final List<net.minecraft.world.entity.Entity> entities = new ArrayList<>();

    public static void main(String[] args) throws Exception {
        // Bootstrap sends System.out and System.err to the logger.
        java.io.PrintStream out = System.out;
        java.io.PrintStream err = System.err;
        try {
            run(args, out);
        } catch (Throwable e) {
            e.printStackTrace(err);
            System.exit(1);
        }
    }

    static void run(String[] args, java.io.PrintStream out) throws Exception {
        boolean ownMode = args.length > 2 && List.of("terrain-marks", "ocean-ruin", "structure-loot", "structure-blocks", "noise-starts").contains(args[0]);
        if (!ownMode && (args.length != 6 || !List.of("feature", "region", "positions", "marks", "region-marks").contains(args[0]))) {
            System.err.println("usage: FeatureOracle feature|region|positions|marks|region-marks <feature>[:<index>] <world> <seed> <x,y,z> <label>");
            System.err.println("       FeatureOracle terrain-marks overworld|nether <seed> <chunk x,z>...");
            System.err.println("       FeatureOracle ocean-ruin <template> warm|cold <integrity> <rotation> <seed> <x,y,z>");
            System.err.println("       FeatureOracle structure-loot|structure-blocks <structure> <world> <chunk x,z> <seed>...");
            System.err.println("       FeatureOracle noise-starts <structure> <seed> <regions>");
            System.exit(2);
        }
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        registries = loadRegistries();
        if (args[0].equals("terrain-marks")) {
            terrainMarks(args, out);
            return;
        }
        long levelSeed = args[0].equals("ocean-ruin") ? Long.parseLong(args[5]) : 0;
        serverLevel = templateLevel(java.nio.file.Path.of(System.getProperty("oracle.work", ".")), levelSeed);
        if (args[0].equals("ocean-ruin")) {
            oceanRuin(args, out);
            return;
        }
        if (args[0].equals("structure-loot") || args[0].equals("structure-blocks")) {
            for (int i = 4; i < args.length; i++) {
                structureLoot(args[1], World.valueOf(args[2].toUpperCase()), args[3], Long.parseLong(args[i]), args[0].equals("structure-blocks"), out);
            }
            return;
        }
        if (args[0].equals("noise-starts")) {
            noiseStarts(args[1], Long.parseLong(args[2]), Integer.parseInt(args[3]), out);
            return;
        }

        String[] name = args[1].matches(".*:\\d+") ? args[1].split(":(?=\\d+$)") : new String[] {args[1]};
        World world = World.valueOf(args[2].toUpperCase());
        long seed = Long.parseLong(args[3]);
        String[] xyz = args[4].split(",");
        BlockPos origin = new BlockPos(Integer.parseInt(xyz[0].trim()), Integer.parseInt(xyz[1].trim()), Integer.parseInt(xyz[2].trim()));

        Feature feature = registries.lookupOrThrow(Registries.FEATURE)
            .getValueOrThrow(ResourceKey.create(Registries.FEATURE, Identifier.parse(name[0])));
        PlacedFeature entry = null;
        if (name.length == 2) {
            entry = ((SimpleRandomSelectorFeature) feature).features().get(Integer.parseInt(name[1])).value();
        }

        // `region`: the nine chunks around chunk (0, 0), each its own ProtoChunk, as the
        // `WorldGenRegion` of a feature step. Otherwise one ProtoChunk stands for every chunk.
        boolean region = args[0].startsWith("region");
        java.util.Map<ChunkPos, ProtoChunk> chunks = new java.util.HashMap<>();
        if (region) {
            for (int cx = -1; cx <= 1; cx++) {
                for (int cz = -1; cz <= 1; cz++) {
                    chunks.put(new ChunkPos(cx, cz), chunk(world, new ChunkPos(cx, cz)));
                }
            }
        } else {
            chunks.put(new ChunkPos(0, 0), chunk(world, new ChunkPos(0, 0)));
        }
        ChunkSource source = (cx, cz) -> {
            ProtoChunk chunk = chunks.get(region ? new ChunkPos(cx, cz) : new ChunkPos(0, 0));
            if (chunk == null) {
                throw new IllegalStateException("chunk " + cx + " " + cz + " is outside the region");
            }
            return chunk;
        };
        WorldGenLevel level = level(source, seed);
        ChunkGenerator generator = generator();
        RandomSource random = new XoroshiroRandomSource(seed);

        if (args[0].equals("positions")) {
            // The placement modifiers of the entry with a feature that records each position and
            // places a tube coral block there.
            List<BlockPos> placed = new ArrayList<>();
            Feature recorder = new Feature() {
                @Override
                public com.mojang.serialization.MapCodec<? extends Feature> codec() {
                    throw new UnsupportedOperationException();
                }

                @Override
                public boolean place(WorldGenLevel l, ChunkGenerator g, RandomSource r, BlockPos pos) {
                    l.setBlock(pos, Blocks.TUBE_CORAL_BLOCK.defaultBlockState(), 2);
                    placed.add(pos.immutable());
                    return true;
                }
            };
            new FeaturePlacer(level, generator).place(new PlacedFeature(Holder.direct(recorder), entry.placement()), random, origin);
            out.println("// " + args[5] + " world=" + world.name().toLowerCase() + " seed=" + seed + " origin=" + origin.toShortString()
                + " count=" + placed.size() + " next=" + random.nextInt());
            for (BlockPos pos : placed) {
                out.println("(" + pos.getX() + ", " + pos.getY() + ", " + pos.getZ() + "),");
            }
            return;
        }

        boolean result = entry != null ? entry.place(level, generator, random, origin) : feature.place(level, generator, random, origin);
        int next = random.nextInt();
        if (args[0].endsWith("marks")) {
            List<BlockPos> marks = new ArrayList<>();
            chunks.values().forEach(chunk -> marks.addAll(marks(chunk)));
            marks.sort(null);
            out.println("// " + args[5] + " world=" + world.name().toLowerCase() + (region ? " region=3x3" : "") + " seed=" + seed
                + " origin=" + origin.toShortString() + " placed=" + result + " marks=" + marks.size() + " next=" + next);
            marks.forEach(pos -> out.println("(" + pos.getX() + ", " + pos.getY() + ", " + pos.getZ() + "),"));
            return;
        }
        List<String> lines = new ArrayList<>();
        int min = region ? -16 : 0;
        int max = region ? 32 : 16;
        for (int x = min; x < max; x++) {
            for (int y = MIN_Y; y < MIN_Y + HEIGHT; y++) {
                for (int z = min; z < max; z++) {
                    BlockState state = source.at(x >> 4, z >> 4).getBlockState(new BlockPos(x, y, z));
                    if (state != world.state(x, y, z)) {
                        lines.add("(" + x + ", " + y + ", " + z + ", " + Block.getId(state) + "), // " + state);
                    }
                }
            }
        }
        out.println("// " + args[5] + " world=" + world.name().toLowerCase() + (region ? " region=3x3" : "") + " seed=" + seed
            + " origin=" + origin.toShortString() + " placed=" + result + " changed=" + lines.size() + " next=" + next);
        lines.forEach(out::println);
    }

    /// The static registries with the block and fluid tags of the vanilla data pack, and the world
    /// registries, as `WorldLoader.load` builds them for a server.
    static RegistryAccess.Frozen loadRegistries() {
        PackRepository packs = ServerPacksSource.createVanillaTrustedRepository();
        packs.reload();
        packs.setSelected(List.of("vanilla"));
        resources = new MultiPackResourceManager(PackType.SERVER_DATA, packs.openAllSelected());
        LayeredRegistryAccess<RegistryLayer> layers = RegistryLayer.createRegistryAccess();
        List<Registry.PendingTags<?>> staticTags = TagLoader.loadTagsForExistingRegistries(resources, layers.getLayer(RegistryLayer.STATIC));
        List<HolderLookup.RegistryLookup<?>> context = TagLoader.buildUpdatedLookups(layers.getAccessForLoading(RegistryLayer.WORLD), staticTags);
        RegistryAccess.Frozen world = RegistryDataLoader.load(resources, context, RegistryDataLoader.WORLD_REGISTRIES, Util.backgroundExecutor()).join();
        staticTags.forEach(Registry.PendingTags::apply);
        RegistryAccess.Frozen access = layers.replaceFrom(RegistryLayer.WORLD, world).compositeAccess();
        // The item components, as `ReloadableServerResources.updateComponentsAndStaticRegistryTags`.
        net.minecraft.core.registries.BuiltInRegistries.DATA_COMPONENT_INITIALIZERS.build(access)
            .forEach(net.minecraft.core.component.DataComponentInitializers.PendingComponents::apply);
        return access;
    }

    /// `TemplateFeature` reads its templates through `level.getLevel().getServer()`. This builds a
    /// real `StructureTemplateManager` over the vanilla data pack and hangs it on a `ServerLevel`
    /// and a server that are allocated without a constructor: nothing else of them is usable.
    static net.minecraft.server.level.ServerLevel templateLevel(java.nio.file.Path work, long seed) throws Exception {
        net.minecraft.world.level.storage.LevelStorageSource.LevelStorageAccess storage =
            net.minecraft.world.level.storage.LevelStorageSource.createDefault(work.resolve("saves")).createAccess("oracle");
        var templates = new net.minecraft.world.level.levelgen.structure.templatesystem.StructureTemplateManager(
            resources, storage, net.minecraft.util.datafix.DataFixers.getDataFixer(), registries.lookupOrThrow(Registries.BLOCK));
        java.lang.reflect.Field unsafeField = sun.misc.Unsafe.class.getDeclaredField("theUnsafe");
        unsafeField.setAccessible(true);
        sun.misc.Unsafe unsafe = (sun.misc.Unsafe) unsafeField.get(null);
        Object server = unsafe.allocateInstance(net.minecraft.server.dedicated.DedicatedServer.class);
        java.lang.reflect.Field managerField = net.minecraft.server.MinecraftServer.class.getDeclaredField("structureTemplateManager");
        unsafe.putObject(server, unsafe.objectFieldOffset(managerField), templates);
        Object level = unsafe.allocateInstance(OracleLevel.class);
        java.lang.reflect.Field serverField = net.minecraft.server.level.ServerLevel.class.getDeclaredField("server");
        unsafe.putObject(level, unsafe.objectFieldOffset(serverField), server);
        setSeed(unsafe, server, seed);
        return (net.minecraft.server.level.ServerLevel) level;
    }

    /// `CappedProcessor` and `DesertPyramidStructure` read the world seed through
    /// `ServerLevel.getSeed`.
    static void setSeed(sun.misc.Unsafe unsafe, Object server, long seed) throws Exception {
        Object worldGenSettings = unsafe.allocateInstance(net.minecraft.world.level.levelgen.WorldGenSettings.class);
        java.lang.reflect.Field optionsField = net.minecraft.world.level.levelgen.WorldGenSettings.class.getDeclaredField("options");
        unsafe.putObject(worldGenSettings, unsafe.objectFieldOffset(optionsField), new net.minecraft.world.level.levelgen.WorldOptions(seed, false, false));
        java.lang.reflect.Field settingsField = net.minecraft.server.MinecraftServer.class.getDeclaredField("worldGenSettings");
        unsafe.putObject(server, unsafe.objectFieldOffset(settingsField), worldGenSettings);
    }

    /// The level that a structure piece makes its entities with. No constructor runs: only the
    /// methods below and the fields of `templateLevel` are usable.
    static final class OracleLevel extends net.minecraft.server.level.ServerLevel {
        private static int nextEntityId;

        private OracleLevel() {
            super(null, null, null, null, null, null, null, false);
        }

        @Override
        public int getNextEntityId() {
            return ++nextEntityId;
        }

        @Override
        public RegistryAccess registryAccess() {
            return registries;
        }

        @Override
        public net.minecraft.world.flag.FeatureFlagSet enabledFeatures() {
            return FeatureFlags.DEFAULT_FLAGS;
        }

        @Override
        public net.minecraft.world.Difficulty getDifficulty() {
            return net.minecraft.world.Difficulty.NORMAL;
        }

        @Override
        public int getSeaLevel() {
            return SEA_LEVEL;
        }

        @Override
        public net.minecraft.world.level.StructureManager structureManager() {
            return new net.minecraft.world.level.StructureManager(null, null, null) {
                @Override
                public net.minecraft.world.level.levelgen.structure.StructureStart getStructureWithPieceAt(
                    BlockPos pos, java.util.function.Predicate<Holder<net.minecraft.world.level.levelgen.structure.Structure>> structures) {
                    return null;
                }
            };
        }

        @Override
        public void playSound(net.minecraft.world.entity.Entity except, double x, double y, double z,
            net.minecraft.sounds.SoundEvent sound, net.minecraft.sounds.SoundSource source, float volume, float pitch) {
        }

        @Override
        public RandomSource getRandom() {
            return regionRandom;
        }
    }

    /// The `PostProcessing` marks of a chunk, by section and then in mark order.
    static List<BlockPos> marks(ProtoChunk chunk) {
        List<BlockPos> marks = new ArrayList<>();
        var sections = chunk.getPostProcessing();
        for (int i = 0; i < sections.length; i++) {
            if (sections[i] != null) {
                for (short packed : sections[i]) {
                    marks.add(ProtoChunk.unpackOffsetCoordinates(packed, chunk.getSectionYFromSectionIndex(i), chunk.getPos()));
                }
            }
        }
        return marks;
    }

    /// The marks of the terrain step (`NoiseBasedChunkGenerator.buildTerrain`) without structures:
    /// noise, aquifers, surface rules and carvers. One line per chunk: `x z:` and the sorted marks.
    static void terrainMarks(String[] args, java.io.PrintStream out) throws Exception {
        boolean nether = args[1].equals("nether");
        long seed = Long.parseLong(args[2]);
        var preset = nether
            ? net.minecraft.world.level.biome.MultiNoiseBiomeSourceParameterLists.NETHER
            : net.minecraft.world.level.biome.MultiNoiseBiomeSourceParameterLists.OVERWORLD;
        Holder<NoiseGeneratorSettings> settings = registries.lookupOrThrow(Registries.NOISE_SETTINGS)
            .getOrThrow(nether ? NoiseGeneratorSettings.NETHER : NoiseGeneratorSettings.OVERWORLD);
        ChunkGenerator generator = new NoiseBasedChunkGenerator(
            net.minecraft.world.level.biome.MultiNoiseBiomeSource.createFromPreset(
                registries.lookupOrThrow(Registries.MULTI_NOISE_BIOME_SOURCE_PARAMETER_LIST).getOrThrow(preset)),
            settings);
        LevelHeightAccessor height = nether ? LevelHeightAccessor.create(0, 256) : LevelHeightAccessor.create(MIN_Y, HEIGHT);
        var randomState = net.minecraft.world.level.levelgen.RandomState.createForGenerator(
            registries.lookupOrThrow(Registries.NOISE), seed, generator, height);
        var structures = new net.minecraft.world.level.StructureManager(null, null, null) {
            @Override
            public List<net.minecraft.world.level.levelgen.structure.StructureStart> startsForStructure(
                int x, int z, java.util.function.Predicate<net.minecraft.world.level.levelgen.structure.Structure> matcher) {
                return List.of();
            }
        };
        var blender = net.minecraft.world.level.levelgen.blending.Blender.empty();
        var containers = PalettedContainerFactory.create(registries);
        for (int i = 3; i < args.length; i++) {
            String[] xz = args[i].split(",");
            ChunkPos pos = new ChunkPos(Integer.parseInt(xz[0]), Integer.parseInt(xz[1]));
            // `ChunkStatusTasks.generateNoiseBiomes` for the 3x3 chunks, then `upscaleBiomes`.
            java.util.Map<ChunkPos, ProtoChunk> chunks = new java.util.HashMap<>();
            for (int dx = -1; dx <= 1; dx++) {
                for (int dz = -1; dz <= 1; dz++) {
                    ProtoChunk chunk = new ProtoChunk(new ChunkPos(pos.x() + dx, pos.z() + dz), UpgradeData.EMPTY, height, containers, null);
                    generator.createNoiseBiomes(randomState, blender, chunk, containers).join();
                    chunks.put(chunk.getPos(), chunk);
                }
            }
            ProtoChunk center = chunks.get(pos);
            center.setPersistedStatus(net.minecraft.world.level.chunk.status.ChunkStatus.BIOMES);
            generator.createBiomes((x, y, z) -> chunks.get(new ChunkPos(x >> 2, z >> 2)).getNoiseBiomeChunk().getNoiseBiome(x, y, z), randomState, center).join();
            generator.buildTerrain(center, blender, randomState, structures, null, center.collectBiomesInPalette(new java.util.HashSet<>())).join();
            List<BlockPos> marks = marks(center);
            marks.sort(null);
            StringBuilder line = new StringBuilder(pos.x() + " " + pos.z() + ":");
            marks.forEach(mark -> line.append(' ').append(mark.getX()).append(',').append(mark.getY()).append(',').append(mark.getZ()));
            out.println(line);
        }
    }

    /// `OceanRuinPieces.OceanRuinPiece` settings on `StructureTemplate.placeInWorld` in water: the
    /// placed positions and the suspicious blocks with their loot seeds, as one JSON line.
    static void oceanRuin(String[] args, java.io.PrintStream out) throws Exception {
        var type = net.minecraft.world.level.levelgen.structure.structures.OceanRuinStructure.Type.valueOf(args[2].toUpperCase());
        var rotation = net.minecraft.world.level.block.Rotation.valueOf(args[4].toUpperCase());
        String[] xyz = args[6].split(",");
        BlockPos position = new BlockPos(Integer.parseInt(xyz[0]), Integer.parseInt(xyz[1]), Integer.parseInt(xyz[2]));
        java.lang.reflect.Method makeSettings = net.minecraft.world.level.levelgen.structure.structures.OceanRuinPieces.OceanRuinPiece.class
            .getDeclaredMethod("makeSettings", net.minecraft.world.level.block.Rotation.class, float.class, type.getClass());
        makeSettings.setAccessible(true);
        var placeSettings = (net.minecraft.world.level.levelgen.structure.templatesystem.StructurePlaceSettings)
            makeSettings.invoke(null, rotation, Float.parseFloat(args[3]), type);
        var template = serverLevel.getServer().getStructureTemplateManager().get(Identifier.parse(args[1])).orElseThrow();
        java.util.Map<ChunkPos, ProtoChunk> chunks = new java.util.HashMap<>();
        WorldGenLevel level = level((x, z) -> chunks.computeIfAbsent(new ChunkPos(x, z), pos -> chunk(World.WATER, pos)), Long.parseLong(args[5]));
        var infos = net.minecraft.world.level.levelgen.structure.templatesystem.StructureTemplate.class.getDeclaredMethods();
        java.lang.reflect.Method process = java.util.Arrays.stream(infos).filter(m -> m.getName().equals("processBlockInfos")).findFirst().orElseThrow();
        java.lang.reflect.Field palettes = template.getClass().getDeclaredField("palettes");
        palettes.setAccessible(true);
        process.setAccessible(true);
        var blocks = placeSettings.getRandomPalette((List) palettes.get(template), position).blocks();
        var processed = (List<net.minecraft.world.level.levelgen.structure.templatesystem.StructureTemplate.StructureBlockInfo>)
            process.invoke(null, level, position, position, placeSettings, blocks);
        List<String> suspicious = new ArrayList<>();
        for (var info : processed) {
            if (info.state().is(Blocks.SUSPICIOUS_SAND) || info.state().is(Blocks.SUSPICIOUS_GRAVEL)) {
                suspicious.add("[" + info.pos().getX() + "," + info.pos().getY() + "," + info.pos().getZ() + ","
                    + info.nbt().getLongOr("LootTableSeed", 0) + "]");
            }
        }
        out.println("{\"template\":\"" + args[1] + "\",\"type\":\"" + args[2] + "\",\"integrity\":" + args[3] + ",\"rotation\":\"" + args[4]
            + "\",\"seed\":" + args[5] + ",\"pos\":[" + args[6] + "],\"processed\":" + processed.size() + ",\"suspicious\":[" + String.join(",", suspicious) + "]}");
    }

    /// A structure start of `Structure.generate` in a flat world, placed chunk by chunk (x, then z)
    /// with the random of `ChunkGenerator.applyBiomeDecoration`: every loot table with its seed in
    /// the block entities and the chest minecarts, as one JSON line. `blocks` adds every block that
    /// differs from the start world.
    static void structureLoot(String name, World world, String chunkArg, long seed, boolean blocks, java.io.PrintStream out) throws Exception {
        java.lang.reflect.Field unsafeField = sun.misc.Unsafe.class.getDeclaredField("theUnsafe");
        unsafeField.setAccessible(true);
        setSeed((sun.misc.Unsafe) unsafeField.get(null), serverLevel.getServer(), seed);
        Registry<net.minecraft.world.level.levelgen.structure.Structure> structures = registries.lookupOrThrow(Registries.STRUCTURE);
        Holder<net.minecraft.world.level.levelgen.structure.Structure> holder =
            structures.getOrThrow(ResourceKey.create(Registries.STRUCTURE, Identifier.parse(name)));
        var structure = holder.value();
        String[] xz = chunkArg.split(",");
        ChunkPos startChunk = new ChunkPos(Integer.parseInt(xz[0]), Integer.parseInt(xz[1]));

        Holder<Biome> plains = registries.lookupOrThrow(Registries.BIOME).getOrThrow(Biomes.PLAINS);
        var settings = new net.minecraft.world.level.levelgen.flat.FlatLevelGeneratorSettings(java.util.Optional.empty(), plains, List.of());
        for (int y = MIN_Y; y < MIN_Y + HEIGHT; y++) {
            settings.getLayers().add(world.state(y));
        }
        ChunkGenerator generator = new net.minecraft.world.level.levelgen.FlatLevelSource(settings) {
            @Override
            public int getSeaLevel() {
                return SEA_LEVEL;
            }

            // `FlatLevelSource` says 0, which moves the structures that a noise world puts deeper.
            @Override
            public int getMinY() {
                return MIN_Y;
            }

            @Override
            public net.minecraft.world.level.levelgen.NoiseColumn getBaseColumn(int x, int z, LevelHeightAccessor accessor,
                net.minecraft.world.level.levelgen.RandomState state) {
                var column = new net.minecraft.world.level.levelgen.NoiseColumn(MIN_Y, HEIGHT);
                for (int y = MIN_Y; y < MIN_Y + HEIGHT; y++) {
                    BlockState block = world.state(x, y, z);
                    if (block.getBlock() instanceof net.minecraft.world.level.block.LiquidBlock) {
                        column.setFluid(y, block);
                    } else if (!block.isAir()) {
                        column.setSolid(y);
                    }
                }
                return column;
            }
        };
        LevelHeightAccessor height = LevelHeightAccessor.create(MIN_Y, HEIGHT);
        var randomState = net.minecraft.world.level.levelgen.RandomState.createForGenerator(
            registries.lookupOrThrow(Registries.NOISE), seed, generator, height);
        var start = structure.generate(holder, net.minecraft.world.level.Level.OVERWORLD, registries, generator, generator.getBiomeSource(),
            randomState.createClimateSampler(net.minecraft.world.level.levelgen.densityfunction.SamplerContext.EMPTY_UNCACHED), randomState,
            serverLevel.getServer().getStructureTemplateManager(), seed, startChunk, height, biome -> true);

        int step = structure.step().ordinal();
        int index = structures.stream().filter(other -> other.step().ordinal() == step).toList().indexOf(structure);
        java.util.Map<ChunkPos, ProtoChunk> chunks = new java.util.HashMap<>();
        WorldGenLevel level = level((x, z) -> chunks.computeIfAbsent(new ChunkPos(x, z), pos -> {
            ProtoChunk chunk = chunk(world, pos);
            chunk.setPersistedStatus(net.minecraft.world.level.chunk.status.ChunkStatus.TERRAIN);
            return chunk;
        }), seed);
        entities.clear();
        var box = start.getBoundingBox();
        for (int x = box.minX() >> 4; x <= box.maxX() >> 4; x++) {
            for (int z = box.minZ() >> 4; z <= box.maxZ() >> 4; z++) {
                ChunkPos pos = new ChunkPos(x, z);
                regionRandom = randomState.getOrCreateRandomFactory(Identifier.withDefaultNamespace("worldgen_region_random")).at(pos.getWorldPosition());
                var random = new net.minecraft.world.level.levelgen.WorldgenRandom(new XoroshiroRandomSource(0));
                long decorationSeed = random.setDecorationSeed(seed, pos.getMinBlockX(), pos.getMinBlockZ());
                random.setFeatureSeed(decorationSeed, index, step);
                start.placeInChunk(level, null, generator, random, new net.minecraft.world.level.levelgen.structure.BoundingBox(
                    pos.getMinBlockX(), MIN_Y + 1, pos.getMinBlockZ(), pos.getMaxBlockX(), MIN_Y + HEIGHT - 1, pos.getMaxBlockZ()), pos);
            }
        }
        regionRandom = null;

        record Loot(BlockPos pos, String table, long seed) {}
        List<Loot> loot = new ArrayList<>();
        for (ProtoChunk chunk : chunks.values()) {
            for (var blockEntity : chunk.getBlockEntities().values()) {
                var tag = blockEntity.saveWithFullMetadata(registries);
                tag.getString("LootTable").ifPresent(table -> loot.add(new Loot(blockEntity.getBlockPos(), table, tag.getLongOr("LootTableSeed", 0))));
            }
        }
        for (var entity : entities) {
            if (entity instanceof net.minecraft.world.entity.vehicle.minecart.MinecartChest cart) {
                loot.add(new Loot(cart.blockPosition(), cart.getContainerLootTable().identifier().toString(), cart.getContainerLootTableSeed()));
            }
        }
        loot.sort(java.util.Comparator.comparing(Loot::pos).thenComparing(Loot::table));
        // The template and the rotation of the first piece: they tell the variant of the start.
        String first = "";
        if (start.getPieces().get(0) instanceof net.minecraft.world.level.levelgen.structure.TemplateStructurePiece piece) {
            java.lang.reflect.Field templateName = net.minecraft.world.level.levelgen.structure.TemplateStructurePiece.class.getDeclaredField("templateName");
            templateName.setAccessible(true);
            first = ",\"template\":\"" + templateName.get(piece) + "\",\"rotation\":\"" + piece.getRotation().getSerializedName() + "\"";
        }
        StringBuilder line = new StringBuilder("{\"structure\":\"" + name + "\",\"world\":\"" + world.name().toLowerCase() + "\",\"chunk\":["
            + chunkArg + "],\"seed\":" + seed + first + ",\"pieces\":" + start.getPieces().size() + ",\"loot\":[");
        for (int i = 0; i < loot.size(); i++) {
            Loot l = loot.get(i);
            line.append(i == 0 ? "" : ",").append("[" + l.pos.getX() + "," + l.pos.getY() + "," + l.pos.getZ() + ",\"" + l.table + "\"," + l.seed + "]");
        }
        line.append("]");
        // The number of allays of each marker of a mansion.
        java.util.Map<BlockPos, Integer> allays = new java.util.TreeMap<>();
        for (var entity : entities) {
            if (entity instanceof net.minecraft.world.entity.animal.allay.Allay) {
                allays.merge(entity.blockPosition(), 1, Integer::sum);
            }
        }
        if (!allays.isEmpty()) {
            line.append(",\"allays\":[" + allays.entrySet().stream()
                .map(entry -> "[" + entry.getKey().getX() + "," + entry.getKey().getY() + "," + entry.getKey().getZ() + "," + entry.getValue() + "]")
                .collect(java.util.stream.Collectors.joining(",")) + "]");
        }
        if (blocks) {
            line.append(changedBlocks(world, chunks.values()));
        }
        out.println(line.append("}"));
    }

    static final String CELLS = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/-_*=()<>[]{}!?#$%&@^~:;,|";

    /// The box around the blocks that differ from the start world, and its cells by y, then z, then
    /// x: a dot for an unchanged block, else the character of its state id in `palette`.
    static String changedBlocks(World world, java.util.Collection<ProtoChunk> chunks) {
        java.util.TreeMap<BlockPos, BlockState> changed = new java.util.TreeMap<>();
        for (ProtoChunk chunk : chunks) {
            for (int y = MIN_Y; y < MIN_Y + HEIGHT; y++) {
                for (int x = chunk.getPos().getMinBlockX(); x <= chunk.getPos().getMaxBlockX(); x++) {
                    for (int z = chunk.getPos().getMinBlockZ(); z <= chunk.getPos().getMaxBlockZ(); z++) {
                        BlockPos at = new BlockPos(x, y, z);
                        BlockState state = chunk.getBlockState(at);
                        if (state != world.state(x, y, z)) {
                            changed.put(at, state);
                        }
                    }
                }
            }
        }
        var box = net.minecraft.world.level.levelgen.structure.BoundingBox.encapsulatingPositions(changed.keySet()).orElseThrow();
        List<Integer> palette = new ArrayList<>();
        StringBuilder cells = new StringBuilder();
        for (int y = box.minY(); y <= box.maxY(); y++) {
            for (int z = box.minZ(); z <= box.maxZ(); z++) {
                for (int x = box.minX(); x <= box.maxX(); x++) {
                    BlockState state = changed.get(new BlockPos(x, y, z));
                    if (state == null) {
                        cells.append('.');
                        continue;
                    }
                    int id = Block.getId(state);
                    if (!palette.contains(id)) {
                        palette.add(id);
                    }
                    cells.append(CELLS.charAt(palette.indexOf(id)));
                }
            }
        }
        return ",\"blocks\":{\"min\":[" + box.minX() + "," + box.minY() + "," + box.minZ() + "],\"size\":[" + box.getXSpan() + "," + box.getYSpan() + ","
            + box.getZSpan() + "],\"palette\":" + palette.toString().replace(" ", "") + ",\"cells\":\"" + cells + "\"}";
    }

    /// The starts of a random spread structure in the noise overworld, one JSON line each with the
    /// box of its pieces before the placement, for the regions `-regions` to `regions`.
    static void noiseStarts(String name, long seed, int regions, java.io.PrintStream out) {
        var holder = registries.lookupOrThrow(Registries.STRUCTURE).getOrThrow(ResourceKey.create(Registries.STRUCTURE, Identifier.parse(name)));
        var structure = holder.value();
        var set = registries.lookupOrThrow(Registries.STRUCTURE_SET).stream()
            .filter(other -> other.structures().stream().anyMatch(entry -> entry.structure().value() == structure)).findFirst().orElseThrow();
        var placement = (net.minecraft.world.level.levelgen.structure.placement.RandomSpreadStructurePlacement) set.placement();
        var preset = registries.lookupOrThrow(Registries.MULTI_NOISE_BIOME_SOURCE_PARAMETER_LIST)
            .getOrThrow(net.minecraft.world.level.biome.MultiNoiseBiomeSourceParameterLists.OVERWORLD);
        ChunkGenerator generator = new NoiseBasedChunkGenerator(net.minecraft.world.level.biome.MultiNoiseBiomeSource.createFromPreset(preset),
            registries.lookupOrThrow(Registries.NOISE_SETTINGS).getOrThrow(NoiseGeneratorSettings.OVERWORLD));
        LevelHeightAccessor height = LevelHeightAccessor.create(MIN_Y, HEIGHT);
        var randomState = net.minecraft.world.level.levelgen.RandomState.createForGenerator(
            registries.lookupOrThrow(Registries.NOISE), seed, generator, height);
        for (int x = -regions; x <= regions; x++) {
            for (int z = -regions; z <= regions; z++) {
                ChunkPos pos = placement.getPotentialStructureChunk(seed, x * placement.spacing(), z * placement.spacing());
                var start = structure.generate(holder, net.minecraft.world.level.Level.OVERWORLD, registries, generator, generator.getBiomeSource(),
                    randomState.createClimateSampler(net.minecraft.world.level.levelgen.densityfunction.SamplerContext.EMPTY_UNCACHED), randomState,
                    serverLevel.getServer().getStructureTemplateManager(), seed, pos, height, structure.biomes()::contains);
                if (start != null) {
                    var box = start.getBoundingBox();
                    out.println("{\"structure\":\"" + name + "\",\"seed\":" + seed + ",\"chunk\":[" + pos.x() + "," + pos.z() + "],\"box\":["
                        + box.minX() + "," + box.minY() + "," + box.minZ() + "," + box.maxX() + "," + box.maxY() + "," + box.maxZ() + "]}");
                }
            }
        }
    }

    interface ChunkSource {
        ProtoChunk at(int chunkX, int chunkZ);
    }

    static ProtoChunk chunk(World world, ChunkPos pos) {
        ProtoChunk chunk = new ProtoChunk(pos, UpgradeData.EMPTY, LevelHeightAccessor.create(MIN_Y, HEIGHT),
            PalettedContainerFactory.create(registries), null);
        for (int y = MIN_Y; y < MIN_Y + HEIGHT; y++) {
            for (int x = 0; x < 16; x++) {
                for (int z = 0; z < 16; z++) {
                    BlockPos at = new BlockPos(pos.getMinBlockX() + x, y, pos.getMinBlockZ() + z);
                    BlockState state = world.state(at.getX(), y, at.getZ());
                    if (!state.isAir()) {
                        chunk.setBlockState(at, state, 0);
                    }
                }
            }
        }
        return chunk;
    }

    static ChunkGenerator generator() {
        Holder<Biome> plains = registries.lookupOrThrow(Registries.BIOME).getOrThrow(Biomes.PLAINS);
        Holder<NoiseGeneratorSettings> settings = registries.lookupOrThrow(Registries.NOISE_SETTINGS).getOrThrow(NoiseGeneratorSettings.OVERWORLD);
        return new NoiseBasedChunkGenerator(new FixedBiomeSource(plains), settings);
    }

    /// A `WorldGenLevel` over the chunks of `source`. Block writes follow `WorldGenRegion.setBlock`. Default methods run their
    /// vanilla body; an abstract method that is not handled here throws, so a feature that needs
    /// more of the level fails loudly instead of reading a made-up value.
    static WorldGenLevel level(ChunkSource source, long seed) {
        Holder<Biome> plains = registries.lookupOrThrow(Registries.BIOME).getOrThrow(Biomes.PLAINS);
        RandomSource levelRandom = RandomSource.create(seed);
        InvocationHandler handler = (proxy, method, args) -> {
            BlockPos at = args != null && args.length > 0 && args[0] instanceof BlockPos p ? p : null;
            ProtoChunk chunk = at != null ? source.at(at.getX() >> 4, at.getZ() >> 4) : null;
            switch (method.getName()) {
                case "getBlockState":
                    return chunk.getBlockState((BlockPos) args[0]);
                case "getFluidState":
                    return chunk.getFluidState((BlockPos) args[0]);
                case "isStateAtPosition":
                    return ((java.util.function.Predicate<BlockState>) args[1]).test(chunk.getBlockState((BlockPos) args[0]));
                case "isFluidAtPosition":
                    return ((java.util.function.Predicate<net.minecraft.world.level.material.FluidState>) args[1]).test(chunk.getFluidState((BlockPos) args[0]));
                case "getBlockEntity":
                    if (args.length == 1) {
                        // `WorldGenRegion.getBlockEntity` makes the block entity of a new block.
                        var blockEntity = chunk.getBlockEntity(at);
                        BlockState state = chunk.getBlockState(at);
                        if (blockEntity == null && state.getBlock() instanceof net.minecraft.world.level.block.EntityBlock block) {
                            blockEntity = block.newBlockEntity(at.immutable(), state);
                            if (blockEntity != null) {
                                chunk.setBlockEntity(blockEntity);
                            }
                        }
                        return blockEntity;
                    }
                    break;
                case "setBlock":
                    if (args.length == 4) {
                        BlockPos pos = (BlockPos) args[0];
                        BlockState state = (BlockState) args[1];
                        int flags = (Integer) args[2];
                        BlockState old = chunk.setBlockState(pos, state, flags);
                        if (state.hasBlockEntity()) {
                            net.minecraft.nbt.CompoundTag tag = new net.minecraft.nbt.CompoundTag();
                            tag.putInt("x", pos.getX());
                            tag.putInt("y", pos.getY());
                            tag.putInt("z", pos.getZ());
                            tag.putString("id", "DUMMY");
                            chunk.setBlockEntityNbt(tag);
                        } else if (old != null && old.hasBlockEntity()) {
                            chunk.removeBlockEntity(pos);
                        }
                        if ((flags & 16) == 0) {
                            BlockPos postProcess = state.getPostProcessPos((WorldGenLevel) proxy, pos);
                            if (postProcess != null) {
                                source.at(postProcess.getX() >> 4, postProcess.getZ() >> 4).markPosForPostProcessing(postProcess);
                            }
                        }
                        return true;
                    }
                    break;
                case "getLevel":
                    return serverLevel;
                case "getChunk":
                    return chunk != null ? chunk : source.at((Integer) args[0], (Integer) args[1]);
                case "getMinY":
                    return MIN_Y;
                case "getHeight":
                    if (args == null || args.length == 0) {
                        return HEIGHT;
                    }
                    if (args.length == 3) {
                        int x = (Integer) args[1];
                        int z = (Integer) args[2];
                        return source.at(x >> 4, z >> 4).getHeight((net.minecraft.world.level.levelgen.Heightmap.Types) args[0], x & 15, z & 15) + 1;
                    }
                    break;
                case "getSeaLevel":
                    return SEA_LEVEL;
                case "getSeed":
                    return seed;
                case "getRandom":
                    return regionRandom != null ? regionRandom : levelRandom;
                case "getCurrentDifficultyAt":
                    return new net.minecraft.world.DifficultyInstance(net.minecraft.world.Difficulty.NORMAL, 0, 0, 0);
                case "getEntities":
                    return List.of();
                case "getRawBrightness":
                    return 0;
                case "environmentAttributes":
                    return net.minecraft.world.attribute.EnvironmentAttributeReader.EMPTY;
                case "getDifficulty":
                    return net.minecraft.world.Difficulty.NORMAL;
                case "addFreshEntity":
                    entities.add((net.minecraft.world.entity.Entity) args[0]);
                    return true;
                case "registryAccess":
                    return registries;
                case "enabledFeatures":
                    return FeatureFlags.DEFAULT_FLAGS;
                case "dimensionType":
                    return registries.lookupOrThrow(Registries.DIMENSION_TYPE).getOrThrow(BuiltinDimensionTypes.OVERWORLD).value();
                case "getUncachedNoiseBiome":
                case "getNoiseBiome":
                case "getBiome":
                    return plains;
                case "isClientSide":
                    return false;
                case "ensureCanWrite":
                    return true;
                case "playSound":
                case "levelEvent":
                case "gameEvent":
                case "scheduleTick":
                    // WorldGenRegion plays nothing; scheduled ticks are not part of the capture.
                    return null;
                case "hashCode":
                    return System.identityHashCode(proxy);
                case "equals":
                    return proxy == args[0];
                case "toString":
                    return "FeatureOracle level";
                default:
                    break;
            }
            if (method.isDefault()) {
                return InvocationHandler.invokeDefault(proxy, method, args);
            }
            throw new UnsupportedOperationException(method.toString());
        };
        return (WorldGenLevel) Proxy.newProxyInstance(FeatureOracle.class.getClassLoader(), new Class<?>[] {WorldGenLevel.class}, handler);
    }
}
