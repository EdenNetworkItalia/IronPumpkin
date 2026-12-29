package oracle;

import java.io.IOException;
import java.io.UncheckedIOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import net.minecraft.core.Registry;
import net.minecraft.core.registries.Registries;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.world.level.biome.FeatureSorter;
import net.minecraft.world.level.chunk.ChunkGenerator;
import net.minecraft.world.level.levelgen.placement.PlacedFeature;
import net.neoforged.fml.common.Mod;
import net.neoforged.neoforge.common.NeoForge;
import net.neoforged.neoforge.event.server.ServerStartedEvent;

/**
 * Writes the feature order of each dimension of a started NeoForge server to the file of the system
 * property {@code oracle.out}, then stops the server. One line per feature: dimension, step, index
 * and name. See README.md.
 */
@Mod("oracle")
public class FeatureOrderMod {
    public FeatureOrderMod() {
        NeoForge.EVENT_BUS.addListener(ServerStartedEvent.class, event -> record(event.getServer()));
    }

    private static void record(MinecraftServer server) {
        Registry<PlacedFeature> names = server.registryAccess().lookupOrThrow(Registries.PLACED_FEATURE);
        List<String> lines = new ArrayList<>();
        for (ServerLevel level : server.getAllLevels()) {
            ChunkGenerator generator = level.getChunkSource().getGenerator();
            List<FeatureSorter.StepFeatureData> steps = FeatureSorter.buildFeaturesPerStep(
                    List.copyOf(generator.getBiomeSource().possibleBiomes()),
                    biome -> generator.getBiomeGenerationSettings(biome).features(),
                    true);
            for (int step = 0; step < steps.size(); step++) {
                List<PlacedFeature> features = steps.get(step).features();
                for (int index = 0; index < features.size(); index++) {
                    lines.add(level.dimension().identifier() + " " + step + " " + index + " " + names.getKey(features.get(index)));
                }
            }
        }
        try {
            Files.write(Path.of(System.getProperty("oracle.out")), lines);
        } catch (IOException e) {
            throw new UncheckedIOException(e);
        }
        server.halt(false);
    }
}
