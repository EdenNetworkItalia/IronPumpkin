import java.io.ByteArrayInputStream;
import java.io.DataInputStream;
import java.io.InputStream;
import java.io.RandomAccessFile;
import java.nio.file.Path;
import java.util.zip.GZIPInputStream;
import java.util.zip.InflaterInputStream;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.nbt.NbtAccounter;
import net.minecraft.nbt.NbtIo;

/// Reads structure starts from the region files of a world that the vanilla server saved and writes
/// them as a gzip NBT compound keyed by structure. See README.md.
///
/// Args: <output.nbt> <entry>..., an entry is `<region dir>:<chunk x>:<chunk z>:<structure>`.
/// With one entry and `--bare`, the output is the start compound itself.
public class StructureStarts {
    public static void main(String[] args) throws Exception {
        boolean bare = args[1].equals("--bare");
        CompoundTag out = new CompoundTag();
        for (int i = bare ? 2 : 1; i < args.length; i++) {
            String[] entry = args[i].split(":", 4);
            int chunkX = Integer.parseInt(entry[1]);
            int chunkZ = Integer.parseInt(entry[2]);
            CompoundTag chunk = readChunk(Path.of(entry[0]), chunkX, chunkZ);
            String status = chunk.getStringOr("status", "");
            if (!status.equals("minecraft:full")) {
                throw new IllegalStateException("chunk " + chunkX + " " + chunkZ + " is at " + status);
            }
            CompoundTag start = chunk.getCompoundOrEmpty("structures").getCompoundOrEmpty("starts").getCompoundOrEmpty(entry[3]);
            if (start.isEmpty()) {
                throw new IllegalStateException("no start of " + entry[3] + " in chunk " + chunkX + " " + chunkZ);
            }
            if (bare) {
                out = start;
            } else {
                out.put(entry[3], start);
            }
        }
        NbtIo.writeCompressed(out, Path.of(args[0]));
    }

    /// The chunk NBT of an Anvil region file, as `RegionFile` stores it: a table of 4 KiB sector
    /// offsets, then per chunk a length, a compression id and the compressed tag.
    static CompoundTag readChunk(Path regionDir, int chunkX, int chunkZ) throws Exception {
        Path file = regionDir.resolve("r." + (chunkX >> 5) + "." + (chunkZ >> 5) + ".mca");
        try (RandomAccessFile region = new RandomAccessFile(file.toFile(), "r")) {
            region.seek(4L * ((chunkX & 31) + (chunkZ & 31) * 32));
            int location = region.readInt();
            if (location == 0) {
                throw new IllegalStateException("chunk " + chunkX + " " + chunkZ + " is not in " + file);
            }
            region.seek((long) (location >>> 8) * 4096);
            int length = region.readInt();
            int compression = region.readByte();
            byte[] data = new byte[length - 1];
            region.readFully(data);
            InputStream raw = new ByteArrayInputStream(data);
            InputStream in = switch (compression) {
                case 1 -> new GZIPInputStream(raw);
                case 2 -> new InflaterInputStream(raw);
                case 3 -> raw;
                default -> throw new IllegalStateException("compression " + compression);
            };
            return NbtIo.read(new DataInputStream(in), NbtAccounter.unlimitedHeap());
        }
    }
}
