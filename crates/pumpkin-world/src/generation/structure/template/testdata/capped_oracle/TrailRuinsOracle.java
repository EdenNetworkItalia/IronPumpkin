import com.google.gson.JsonParser;
import com.mojang.serialization.JsonOps;
import it.unimi.dsi.fastutil.ints.IntArrayList;
import java.lang.reflect.Field;
import java.lang.reflect.Proxy;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.stream.IntStream;
import net.minecraft.SharedConstants;
import net.minecraft.core.BlockPos;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.nbt.NbtAccounter;
import net.minecraft.nbt.NbtIo;
import net.minecraft.server.Bootstrap;
import net.minecraft.util.RandomSource;
import net.minecraft.util.Util;
import net.minecraft.util.valueproviders.IntProvider;
import net.minecraft.world.level.ServerLevelAccessor;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.levelgen.structure.templatesystem.BlockIgnoreProcessor;
import net.minecraft.world.level.levelgen.structure.templatesystem.CappedProcessor;
import net.minecraft.world.level.levelgen.structure.templatesystem.JigsawReplacementProcessor;
import net.minecraft.world.level.levelgen.structure.templatesystem.StructurePlaceSettings;
import net.minecraft.world.level.levelgen.structure.templatesystem.StructureProcessor;
import net.minecraft.world.level.levelgen.structure.templatesystem.StructureProcessorList;
import net.minecraft.world.level.levelgen.structure.templatesystem.StructureProcessorType;
import net.minecraft.world.level.levelgen.structure.templatesystem.StructureTemplate;

// StructureTemplate.processBlockInfos of 26.3 for a trail ruins template, with the processors of
// SinglePoolElement.getSettings and a processor list, in a world of air. The template, the
// processors and processBlock are vanilla. CappedProcessor.finalizeProcessing needs
// ServerLevel.getSeed, so its few lines run here on the vanilla random, limit and shuffle, with
// the vanilla delegate. The tag trail_ruins_replaceable is unbound without a server; the
// processor list matches its only block, gravel, with block_match instead.
// Args: datapack dir, template name, processor list name, seed, x, y, z.
public class TrailRuinsOracle {
    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        Path data = Path.of(args[0]);
        String name = args[1];
        String list = args[2];
        long seed = Long.parseLong(args[3]);
        BlockPos position = new BlockPos(Integer.parseInt(args[4]), Integer.parseInt(args[5]), Integer.parseInt(args[6]));

        CompoundTag tag = NbtIo.readCompressed(data.resolve("structure/" + name + ".nbt"), NbtAccounter.unlimitedHeap());
        StructureTemplate template = new StructureTemplate();
        template.load(BuiltInRegistries.BLOCK, tag);

        String json = Files.readString(data.resolve("worldgen/processor_list/" + list + ".json"))
            .replaceAll("\\{\\s*\"predicate_type\"\\s*:\\s*\"minecraft:tag_match\"\\s*,\\s*\"tag\"\\s*:\\s*\"minecraft:trail_ruins_replaceable\"\\s*\\}",
                "{\"predicate_type\":\"minecraft:block_match\",\"block\":\"minecraft:gravel\"}");
        StructureProcessorList processors = StructureProcessorType.DIRECT_CODEC
            .parse(JsonOps.INSTANCE, JsonParser.parseString(json)).getOrThrow();

        StructurePlaceSettings settings = new StructurePlaceSettings();
        settings.addProcessor(BlockIgnoreProcessor.STRUCTURE_BLOCK);
        settings.addProcessor(JigsawReplacementProcessor.INSTANCE);
        processors.list().forEach(settings::addProcessor);

        ServerLevelAccessor level = (ServerLevelAccessor) Proxy.newProxyInstance(
            TrailRuinsOracle.class.getClassLoader(), new Class<?>[] {ServerLevelAccessor.class},
            (proxy, method, margs) -> switch (method.getName()) {
                case "getBlockState" -> Blocks.AIR.defaultBlockState();
                case "getFluidState" -> Blocks.AIR.defaultBlockState().getFluidState();
                case "holderLookup" -> BuiltInRegistries.BLOCK;
                default -> throw new UnsupportedOperationException(method.getName());
            });

        Field palettesField = StructureTemplate.class.getDeclaredField("palettes");
        palettesField.setAccessible(true);
        @SuppressWarnings("unchecked")
        List<StructureTemplate.Palette> palettes = (List<StructureTemplate.Palette>) palettesField.get(template);
        List<StructureTemplate.StructureBlockInfo> blocks = settings.getRandomPalette(palettes, position).blocks();

        List<StructureTemplate.StructureBlockInfo> original = new ArrayList<>();
        List<StructureTemplate.StructureBlockInfo> processed = new ArrayList<>();
        for (StructureTemplate.StructureBlockInfo blockInfo : blocks) {
            BlockPos blockPos = StructureTemplate.calculateRelativePosition(settings, blockInfo.pos()).offset(position);
            StructureTemplate.StructureBlockInfo info = new StructureTemplate.StructureBlockInfo(
                blockPos, blockInfo.state(), blockInfo.nbt() != null ? blockInfo.nbt().copy() : null);
            for (StructureProcessor processor : settings.getProcessors()) {
                if (info == null) break;
                info = processor.processBlock(level, position, BlockPos.ZERO, blockInfo.pos(), info, settings);
            }
            if (info != null) {
                processed.add(info);
                original.add(blockInfo);
            }
        }

        Field delegateField = CappedProcessor.class.getDeclaredField("delegate");
        Field limitField = CappedProcessor.class.getDeclaredField("limit");
        delegateField.setAccessible(true);
        limitField.setAccessible(true);
        for (StructureProcessor processor : settings.getProcessors()) {
            if (!(processor instanceof CappedProcessor capped)) continue;
            StructureProcessor delegate = (StructureProcessor) delegateField.get(capped);
            IntProvider limit = (IntProvider) limitField.get(capped);
            if (limit.maxInclusive() == 0 || processed.isEmpty()) continue;
            RandomSource random = RandomSource.createThreadLocalInstance(seed).forkPositional().at(position);
            int maxToReplace = Math.min(limit.sample(random), processed.size());
            if (maxToReplace < 1) continue;
            IntArrayList indices = Util.toShuffledList(IntStream.range(0, processed.size()), random);
            int replaced = 0;
            for (int k = 0; k < indices.size() && replaced < maxToReplace; k++) {
                int index = indices.getInt(k);
                StructureTemplate.StructureBlockInfo current = processed.get(index);
                StructureTemplate.StructureBlockInfo altered = delegate.processBlock(level, position, BlockPos.ZERO, original.get(index).pos(), current, settings);
                if (altered != null && !current.equals(altered)) {
                    replaced++;
                    processed.set(index, altered);
                }
            }
        }

        StringBuilder out = new StringBuilder();
        out.append("{\"template\":\"").append(name).append("\",\"processors\":\"").append(list)
            .append("\",\"seed\":").append(seed).append(",\"pos\":[").append(position.getX()).append(',')
            .append(position.getY()).append(',').append(position.getZ()).append("],\"processed\":").append(processed.size())
            .append(",\"suspicious\":[");
        boolean first = true;
        int dirt = 0;
        for (StructureTemplate.StructureBlockInfo info : processed) {
            if (info.state().is(Blocks.DIRT) || info.state().is(Blocks.COARSE_DIRT) || info.state().is(Blocks.PACKED_MUD)) dirt++;
            if (!info.state().is(Blocks.SUSPICIOUS_GRAVEL) && !info.state().is(Blocks.SUSPICIOUS_SAND)) continue;
            if (!first) out.append(',');
            first = false;
            out.append('[').append(info.pos().getX()).append(',').append(info.pos().getY()).append(',').append(info.pos().getZ())
                .append(",\"").append(BuiltInRegistries.BLOCK.getKey(info.state().getBlock()).getPath()).append("\"]");
        }
        out.append("],\"rule_outputs\":").append(dirt).append('}');
        System.out.println(out);
    }
}
