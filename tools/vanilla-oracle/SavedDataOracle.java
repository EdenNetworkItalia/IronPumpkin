import com.mojang.serialization.Codec;
import com.mojang.serialization.DynamicOps;
import java.io.IOException;
import java.io.PrintStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.stream.Stream;
import net.minecraft.SharedConstants;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.nbt.ListTag;
import net.minecraft.nbt.NbtAccounter;
import net.minecraft.nbt.NbtIo;
import net.minecraft.nbt.NbtOps;
import net.minecraft.nbt.NbtUtils;
import net.minecraft.nbt.Tag;
import net.minecraft.data.registries.VanillaRegistries;
import net.minecraft.server.Bootstrap;
import net.minecraft.server.bossevents.CustomBossEvents;
import net.minecraft.util.datafix.DataFixTypes;
import net.minecraft.util.datafix.DataFixers;
import net.minecraft.world.RandomSequences;
import net.minecraft.world.Stopwatches;
import net.minecraft.world.clock.PackedClockStates;
import net.minecraft.world.level.border.WorldBorder;
import net.minecraft.world.level.saveddata.WeatherData;
import net.minecraft.world.level.timers.TimerQueue;
import net.minecraft.world.scores.ScoreboardSaveData;

/**
 * Reads the saved data files of a world with the vanilla codecs. The names are relative to the world
 * folder.
 *
 * <p>{@code check <world> <out>}: decodes each file, encodes it again as vanilla would write it
 * into {@code out}, and reports a decode error or a difference. {@code equal <a> <b>}: compares the
 * {@code data} of the files of two worlds. The order of the lists that vanilla keeps in a map or a
 * set does not count. A running stopwatch differs by the time between the two reads.
 *
 * <p>{@code fix <world> <out>}: converts the scoreboard of an older version with the data fixer of
 * vanilla and writes what vanilla would save into {@code out}.
 */
public class SavedDataOracle {
    /** The lists whose order vanilla does not keep. */
    private static final Set<String> UNORDERED =
        Set.of("Objectives", "PlayerScores", "Teams", "Players", "events");

    /** The bootstrap of vanilla sends {@code System.out} to its logger. */
    private static final PrintStream OUT = System.out;

    private static int failures = 0;

    private static DynamicOps<Tag> ops;

    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        // The keys of the clocks are entries of a registry.
        ops = VanillaRegistries.createWorldLookup().createSerializationContext(NbtOps.INSTANCE);
        Path first = Path.of(args[1]), second = Path.of(args[2]);
        if (args[0].equals("check")) {
            check(first, second);
        } else if (args[0].equals("fix")) {
            fix(first, second);
        } else {
            equal(first, second);
        }
        System.exit(failures == 0 ? 0 : 1);
    }

    private static Map<String, Codec<?>> codecs(Path world) throws Exception {
        Map<String, Codec<?>> codecs = new LinkedHashMap<>();
        codecs.put("data/minecraft/scoreboard.dat", ScoreboardSaveData.TYPE.codec());
        codecs.put("data/minecraft/custom_boss_events.dat", CustomBossEvents.TYPE.codec());
        codecs.put("data/minecraft/scheduled_events.dat", TimerQueue.TYPE.codec());
        codecs.put("data/minecraft/stopwatches.dat", Stopwatches.TYPE.codec());
        codecs.put("data/minecraft/random_sequences.dat", RandomSequences.TYPE.codec());
        codecs.put("data/minecraft/weather.dat", WeatherData.TYPE.codec());
        codecs.put("data/minecraft/world_clocks.dat", PackedClockStates.CODEC);
        // The codec of the type gives the values that a level applied, not those that it read.
        for (String dimension : List.of("overworld", "the_nether", "the_end")) {
            String name = "dimensions/minecraft/" + dimension + "/data/minecraft/world_border.dat";
            codecs.put(name, WorldBorder.Settings.CODEC);
        }
        var container = Class.forName("net.minecraft.world.level.storage.CommandStorage$Container")
            .getDeclaredField("CODEC");
        container.setAccessible(true);
        Codec<?> storage = (Codec<?>) container.get(null);
        // The namespace "." has its file directly in the data folder.
        if (Files.isRegularFile(world.resolve("data").resolve("command_storage.dat"))) {
            codecs.put("data/command_storage.dat", storage);
        }
        try (Stream<Path> namespaces = Files.list(world.resolve("data"))) {
            namespaces.sorted().forEach(namespace -> {
                String name = "data/" + namespace.getFileName() + "/command_storage.dat";
                if (Files.exists(namespace.resolve("command_storage.dat"))) {
                    codecs.put(name, storage);
                }
            });
        }
        return codecs;
    }

    private static CompoundTag read(Path file) throws IOException {
        return NbtIo.readCompressed(file, NbtAccounter.unlimitedHeap());
    }

    private static void check(Path world, Path out) throws Exception {
        for (var entry : codecs(world).entrySet()) {
            Path file = world.resolve(entry.getKey());
            if (!Files.exists(file)) {
                OUT.println("ABSENT " + entry.getKey());
                continue;
            }
            CompoundTag root = read(file);
            Tag written = reencode(entry.getValue(), root.getCompoundOrEmpty("data"), entry.getKey());
            if (written == null) {
                continue;
            }
            CompoundTag copy = root.copy();
            copy.put("data", written);
            Path target = out.resolve(entry.getKey());
            Files.createDirectories(target.getParent());
            NbtIo.writeCompressed(copy, target);
            compare(entry.getKey(), root.getCompoundOrEmpty("data"), written);
        }
    }

    private static void fix(Path world, Path out) throws Exception {
        String name = "data/minecraft/scoreboard.dat";
        CompoundTag root = read(world.resolve(name));
        int version = NbtUtils.getDataVersion(root, 1343);
        CompoundTag fixed = DataFixTypes.SAVED_DATA_SCOREBOARD.updateToCurrentVersion(
            DataFixers.getDataFixer(), root, version);
        Tag written =
            reencode(ScoreboardSaveData.TYPE.codec(), fixed.getCompoundOrEmpty("data"), name);
        if (written == null) {
            return;
        }
        fixed.put("data", written);
        Path target = out.resolve(name);
        Files.createDirectories(target.getParent());
        NbtIo.writeCompressed(fixed, target);
        OUT.println("FIXED " + name + " from " + version);
    }

    private static <T> Tag reencode(Codec<T> codec, Tag data, String name) {
        var parsed = codec.parse(ops, data);
        if (parsed.error().isPresent()) {
            failures++;
            OUT.println("ERROR " + name + ": " + parsed.error().get().message());
            return null;
        }
        return codec.encodeStart(ops, parsed.result().orElseThrow()).getOrThrow();
    }

    private static void equal(Path first, Path second) throws Exception {
        for (String name : codecs(first).keySet()) {
            Path a = first.resolve(name), b = second.resolve(name);
            if (Files.exists(a) != Files.exists(b)) {
                failures++;
                OUT.println("DIFF " + name + ": only one world has it");
            } else if (Files.exists(a)) {
                compare(name, read(a).getCompoundOrEmpty("data"), read(b).getCompoundOrEmpty("data"));
            }
        }
    }

    private static void compare(String name, Tag expected, Tag actual) {
        Tag a = normalize("", expected), b = normalize("", actual);
        if (a.equals(b)) {
            OUT.println("OK " + name);
        } else {
            failures++;
            OUT.println("DIFF " + name + "\n  " + a + "\n  " + b);
        }
    }

    private static Tag normalize(String key, Tag tag) {
        if (tag instanceof CompoundTag compound) {
            CompoundTag out = new CompoundTag();
            for (String child : compound.keySet()) {
                out.put(child, normalize(child, compound.get(child)));
            }
            return out;
        }
        if (tag instanceof ListTag list) {
            List<Tag> entries = new ArrayList<>();
            for (Tag entry : list) {
                entries.add(normalize("", entry));
            }
            if (UNORDERED.contains(key)) {
                entries.sort(Comparator.comparing(Tag::toString));
            }
            ListTag out = new ListTag();
            out.addAll(entries);
            return out;
        }
        return tag;
    }
}
