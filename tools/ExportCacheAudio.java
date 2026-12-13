// SPDX-License-Identifier: AGPL-3.0-or-later
import java.io.ByteArrayOutputStream;
import java.io.DataOutputStream;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.zip.CRC32;
import rt4.BufferedFile;
import rt4.Cache;
import rt4.FileOnDisk;
import rt4.Js5;
import rt4.Js5Index;
import rt4.Js5ResourceProvider;
import rt4.PcmSound;
import rt4.Song;
import rt4.SynthSound;

/** Exports MIDI events and native synthesized scenery PCM from the revision 530 cache. */
public final class ExportCacheAudio {
    private static Path cacheFile(Path cache, String name) {
        Path plain = cache.resolve("main_file_cache." + name);
        return Files.isRegularFile(plain) ? plain : plain.resolveSibling(plain.getFileName() + ".dat");
    }

    private static BufferedFile open(Path path) throws IOException {
        return new BufferedFile(new FileOnDisk(path.toFile(), "r", -1), 16384, 0);
    }

    private static Js5 archive(Path root, BufferedFile data, Cache master, int index) throws IOException {
        Cache disk = new Cache(index, data, open(cacheFile(root, "idx" + index)), 0xffffff);
        byte[] reference = master.read(index);
        if (reference == null) {
            throw new IOException("Missing reference table for archive " + index);
        }
        CRC32 checksum = new CRC32();
        checksum.update(reference);
        Js5Index table = new Js5Index(reference, (int) checksum.getValue());
        return new Js5(new Js5ResourceProvider() {
            @Override public Js5Index fetchIndex() { return table; }
            @Override public void prefetchGroup(int group) {}
            @Override public int getPercentageComplete(int group) { return 100; }
            @Override public byte[] fetchGroup(int group) { return disk.read(group); }
        }, true, true);
    }

    private static void intLE(DataOutputStream output, int value) throws IOException {
        output.writeInt(Integer.reverseBytes(value));
    }

    private static void shortLE(DataOutputStream output, int value) throws IOException {
        output.writeShort(Short.reverseBytes((short) value));
    }

    private static byte[] pcmWav(PcmSound sound, int start, int end) throws IOException {
        int length = end - start;
        int padding = length & 1;
        var bytes = new ByteArrayOutputStream(44 + length + padding);
        try (var wav = new DataOutputStream(bytes)) {
            wav.writeBytes("RIFF");
            intLE(wav, 36 + length + padding);
            wav.writeBytes("WAVEfmt ");
            intLE(wav, 16);
            shortLE(wav, 1);
            shortLE(wav, 1);
            intLE(wav, sound.rate);
            intLE(wav, sound.rate);
            shortLE(wav, 1);
            shortLE(wav, 8);
            wav.writeBytes("data");
            intLE(wav, length);
            // PCM in an 8-bit WAV is unsigned. The cache client produces signed samples.
            byte[] samples = new byte[length];
            for (int i = 0; i < length; i++) {
                samples[i] = (byte) (sound.samples[start + i] ^ 0x80);
            }
            wav.write(samples);
            if (padding != 0) wav.writeByte(0);
        }
        return bytes.toByteArray();
    }

    private static void writeAsset(Path destination, byte[] contents) throws IOException {
        if (Files.isRegularFile(destination)) return;
        Files.createDirectories(destination.getParent());
        Path temporary = Files.createTempFile(destination.getParent(), "audio-", ".tmp");
        try {
            Files.write(temporary, contents);
            Files.move(temporary, destination);
        } finally {
            Files.deleteIfExists(temporary);
        }
    }

    public static void main(String[] args) throws IOException {
        Path cache = Path.of(args[0]);
        if (!Files.exists(cacheFile(cache, "dat2"))) {
            cache = cache.resolve("LIVE");
        }
        Path output = Path.of(args[1]);
        BufferedFile data = open(cacheFile(cache, "dat2"));
        Cache master = new Cache(255, data, open(cacheFile(cache, "idx255")), 0xffffff);
        Js5 effects = archive(cache, data, master, 4);
        Js5 music = null;
        for (String request : Files.readAllLines(Path.of(args[2]))) {
            String[] parts = request.split(" ");
            String kind = parts[0];
            int id = Integer.parseInt(parts[1]);
            boolean isMusic = kind.equals("music");
            String name = kind + "/" + id + (isMusic ? ".mid" : ".wav");
            Path destination = output.resolve(name);
            if (!Files.isRegularFile(destination)) {
                if (isMusic) {
                    if (music == null) music = archive(cache, data, master, 6);
                    Song song = Song.create(music, id, 0);
                    if (song == null) {
                        System.err.printf("Warning: music track %d is absent from the cache.%n", id);
                        continue;
                    }
                    writeAsset(destination, song.midiBytes);
                } else {
                    SynthSound definition = SynthSound.create(effects, id, 0);
                    if (definition == null) throw new IOException("Missing scenery sound " + id);
                    PcmSound sound = definition.toPcmSound();
                    int sampleCount = sound.samples.length;
                    boolean partialLoop = kind.equals("loops") && sound.start >= 0
                        && sound.start < sound.end && sound.end <= sampleCount
                        && (sound.start != 0 || sound.end != sampleCount);
                    if (partialLoop) {
                        // GMod loops the entire playback file. Keep the full sound alongside its exact loop.
                        writeAsset(output.resolve("loops/" + id + "-full.wav"), pcmWav(sound, 0, sampleCount));
                        writeAsset(destination, pcmWav(sound, sound.start, sound.end));
                    } else {
                        writeAsset(destination, pcmWav(sound, 0, sampleCount));
                    }
                }
            }
            System.out.println(name);
            if (kind.equals("loops")) {
                String fullName = "loops/" + id + "-full.wav";
                if (Files.isRegularFile(output.resolve(fullName))) System.out.println(fullName);
            }
        }
    }
}
