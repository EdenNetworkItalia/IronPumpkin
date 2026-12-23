import it.unimi.dsi.fastutil.ints.IntArrayList;
import java.util.stream.IntStream;
import net.minecraft.util.RandomSource;
import net.minecraft.util.Util;
import net.minecraft.util.valueproviders.ConstantInt;
import net.minecraft.util.valueproviders.IntProvider;
import net.minecraft.util.valueproviders.UniformInt;

// The pick of CappedProcessor.finalizeProcessing on the 26.3 server classes: the random, the
// limit sample and the shuffle come from vanilla. The delegate changes the block at index i when
// i % 3 != 1. Prints one JSON line per case.
public class CappedOracle {
    static void run(long seed, int x, int y, int z, int size, IntProvider limit, String limitText) {
        StringBuilder out = new StringBuilder();
        out.append("{\"seed\":").append(seed).append(",\"pos\":[").append(x).append(',').append(y).append(',').append(z)
            .append("],\"size\":").append(size).append(",\"limit\":").append(limitText).append(",\"replaced\":[");
        if (limit.maxInclusive() != 0 && size > 0) {
            RandomSource random = RandomSource.createThreadLocalInstance(seed).forkPositional().at(x, y, z);
            int maxToReplace = Math.min(limit.sample(random), size);
            if (maxToReplace >= 1) {
                IntArrayList indices = Util.toShuffledList(IntStream.range(0, size), random);
                int replaced = 0;
                boolean first = true;
                for (int k = 0; k < indices.size() && replaced < maxToReplace; k++) {
                    int index = indices.getInt(k);
                    if (index % 3 != 1) {
                        replaced++;
                        if (!first) out.append(',');
                        out.append(index);
                        first = false;
                    }
                }
            }
        }
        out.append("]}");
        System.out.println(out);
    }

    public static void main(String[] args) {
        long[] seeds = {0L, 42L, -4172144997902289642L, 8675309L};
        int[][] positions = {{0, 0, 0}, {-120, 41, 376}, {3000, -12, -999}};
        int[] sizes = {1, 2, 7, 300, 1713};
        for (long seed : seeds) {
            for (int[] p : positions) {
                for (int size : sizes) {
                    run(seed, p[0], p[1], p[2], size, ConstantInt.of(6), "{\"constant\":6}");
                    run(seed, p[0], p[1], p[2], size, ConstantInt.of(2), "{\"constant\":2}");
                    run(seed, p[0], p[1], p[2], size, UniformInt.of(1, 4), "{\"uniform\":[1,4]}");
                }
            }
        }
    }
}
