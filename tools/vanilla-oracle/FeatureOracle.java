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
        DESERT, CAVE, DEEP_DARK, OCEAN, WATER;

        BlockState state(int y) {
            return switch (this) {
                case DESERT -> y <= 63 ? Blocks.SAND.defaultBlockState() : Blocks.AIR.defaultBlockState();
                case CAVE -> y >= 60 && y <= 72 ? Blocks.AIR.defaultBlockState() : Blocks.STONE.defaultBlockState();
                case DEEP_DARK -> y >= -30 && y <= -20 ? Blocks.AIR.defaultBlockState() : Blocks.DEEPSLATE.defaultBlockState();
                case OCEAN -> y <= 50 ? Blocks.SAND.defaultBlockState() : y <= 62 ? Blocks.WATER.defaultBlockState() : Blocks.AIR.defaultBlockState();
                case WATER -> y >= 50 && y < 80 ? Blocks.WATER.defaultBlockState() : Blocks.AIR.defaultBlockState();
            };
        }
    }

    static RegistryAccess.Frozen registries;
    static MultiPackResourceManager resources;
    static net.minecraft.server.level.ServerLevel serverLevel;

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
        if (args.length != 6 || !List.of("feature", "region", "positions").contains(args[0])) {
            System.err.println("usage: FeatureOracle feature|region|positions <feature>[:<index>] <world> <seed> <x,y,z> <label>");
            System.exit(2);
        }
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        registries = loadRegistries();
        serverLevel = templateLevel(java.nio.file.Path.of(System.getProperty("oracle.work", ".")));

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
        boolean region = args[0].equals("region");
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
        List<String> lines = new ArrayList<>();
        int min = region ? -16 : 0;
        int max = region ? 32 : 16;
        for (int x = min; x < max; x++) {
            for (int y = MIN_Y; y < MIN_Y + HEIGHT; y++) {
                for (int z = min; z < max; z++) {
                    BlockState state = source.at(x >> 4, z >> 4).getBlockState(new BlockPos(x, y, z));
                    if (state != world.state(y)) {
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
        return layers.replaceFrom(RegistryLayer.WORLD, world).compositeAccess();
    }

    /// `TemplateFeature` reads its templates through `level.getLevel().getServer()`. This builds a
    /// real `StructureTemplateManager` over the vanilla data pack and hangs it on a `ServerLevel`
    /// and a server that are allocated without a constructor: nothing else of them is usable.
    static net.minecraft.server.level.ServerLevel templateLevel(java.nio.file.Path work) throws Exception {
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
        Object level = unsafe.allocateInstance(net.minecraft.server.level.ServerLevel.class);
        java.lang.reflect.Field serverField = net.minecraft.server.level.ServerLevel.class.getDeclaredField("server");
        unsafe.putObject(level, unsafe.objectFieldOffset(serverField), server);
        return (net.minecraft.server.level.ServerLevel) level;
    }

    interface ChunkSource {
        ProtoChunk at(int chunkX, int chunkZ);
    }

    static ProtoChunk chunk(World world, ChunkPos pos) {
        ProtoChunk chunk = new ProtoChunk(pos, UpgradeData.EMPTY, LevelHeightAccessor.create(MIN_Y, HEIGHT),
            PalettedContainerFactory.create(registries), null);
        for (int y = MIN_Y; y < MIN_Y + HEIGHT; y++) {
            BlockState state = world.state(y);
            if (state.isAir()) {
                continue;
            }
            for (int x = 0; x < 16; x++) {
                for (int z = 0; z < 16; z++) {
                    chunk.setBlockState(new BlockPos(pos.getMinBlockX() + x, y, pos.getMinBlockZ() + z), state, 0);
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
                        return chunk.getBlockEntity((BlockPos) args[0]);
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
                    break;
                case "getSeaLevel":
                    return SEA_LEVEL;
                case "getSeed":
                    return seed;
                case "getRandom":
                    return levelRandom;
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
