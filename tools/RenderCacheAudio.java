// SPDX-License-Identifier: AGPL-3.0-or-later
import java.io.IOException;
import java.io.RandomAccessFile;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.zip.CRC32;
import rt4.AudioChannel;
import rt4.BufferedFile;
import rt4.Cache;
import rt4.FileOnDisk;
import rt4.Js5;
import rt4.Js5Index;
import rt4.Js5ResourceProvider;
import rt4.MidiPcmStream;
import rt4.PcmSound;
import rt4.Song;
import rt4.SoundBank;
import rt4.SynthSound;

/** Renders revision 530 audio through the installed 2009Scape client's native decoder and mixer. */
public final class RenderCacheAudio {
    private static final int MUSIC_RATE = 44100;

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

    private static void intLE(RandomAccessFile output, int value) throws IOException {
        output.writeInt(Integer.reverseBytes(value));
    }

    private static void shortLE(RandomAccessFile output, int value) throws IOException {
        output.writeShort(Short.reverseBytes((short) value));
    }

    private static void beginWav(RandomAccessFile output, int rate, int channels) throws IOException {
        output.setLength(0);
        output.writeBytes("RIFF");
        intLE(output, 0);
        output.writeBytes("WAVEfmt ");
        intLE(output, 16);
        shortLE(output, 1);
        shortLE(output, channels);
        intLE(output, rate);
        intLE(output, rate * channels * 2);
        shortLE(output, channels * 2);
        shortLE(output, 16);
        output.writeBytes("data");
        intLE(output, 0);
    }

    private static void finishWav(RandomAccessFile output) throws IOException {
        int size = Math.toIntExact(output.length());
        output.seek(4);
        intLE(output, size - 8);
        output.seek(40);
        intLE(output, size - 44);
    }

    private static void writeEffect(Path output, PcmSound effect, boolean loop) throws IOException {
        boolean hasLoop = loop && effect.start >= 0 && effect.start < effect.end && effect.end <= effect.samples.length;
        int start = hasLoop ? effect.start : 0;
        int end = hasLoop ? effect.end : effect.samples.length;
        try (RandomAccessFile wav = new RandomAccessFile(output.toFile(), "rw")) {
            beginWav(wav, effect.rate, 1);
            for (int sample = start; sample < end; sample++) {
                shortLE(wav, effect.samples[sample] << 8);
            }
            finishWav(wav);
        }
    }

    private static void writeSong(Path output, Song song, Js5 instruments, SoundBank bank) throws IOException {
        MidiPcmStream stream = new MidiPcmStream();
        stream.init();
        // The live client budgets sample decoding per poll and resumes on the next poll.
        int polls = 0;
        while (!stream.isSongReady(song, instruments, bank) && ++polls < 256) {
            // Continue decoding cached instruments until the song is ready.
        }
        if (polls == 256) {
            throw new IOException("Could not load the song's cache instruments");
        }
        stream.releaseInstruments();
        stream.setVolume(256);
        stream.method4431(false, song);
        int[] mix = new int[2048];
        byte[] pcm = new byte[mix.length * 2];
        try (RandomAccessFile wav = new RandomAccessFile(output.toFile(), "rw")) {
            beginWav(wav, MUSIC_RATE, 2);
            int blocks = 0;
            while (stream.isValid()) {
                if (++blocks > MUSIC_RATE * 1800 / 1024) {
                    throw new IOException("Song playback exceeded 30 minutes");
                }
                java.util.Arrays.fill(mix, 0);
                stream.read(mix, 0, 1024);
                for (int index = 0; index < mix.length; index++) {
                    int sample = Math.max(-32768, Math.min(32767, mix[index] >> 8));
                    pcm[index * 2] = (byte) sample;
                    pcm[index * 2 + 1] = (byte) (sample >> 8);
                }
                wav.write(pcm);
            }
            finishWav(wav);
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
        Js5 instruments = null;
        SoundBank bank = null;
        AudioChannel.sampleRate = MUSIC_RATE;
        AudioChannel.stereo = true;
        for (String request : Files.readAllLines(Path.of(args[2]))) {
            String[] parts = request.split(" ");
            String kind = parts[0];
            int id = Integer.parseInt(parts[1]);
            Path destination = output.resolve(kind).resolve(id + ".wav");
            if (Files.isRegularFile(destination)) continue;
            Files.createDirectories(destination.getParent());
            Path temporary = Files.createTempFile(destination.getParent(), id + "-", ".tmp");
            try {
                if (kind.equals("music")) {
                    if (music == null) {
                        music = archive(cache, data, master, 6);
                        instruments = archive(cache, data, master, 15);
                        bank = new SoundBank(effects, archive(cache, data, master, 14));
                    }
                    Song song = Song.create(music, id, 0);
                    if (song == null) {
                        System.err.printf("Warning: music track %d is absent from the cache.%n", id);
                        continue;
                    }
                    writeSong(temporary, song, instruments, bank);
                } else {
                    SynthSound synth = SynthSound.create(effects, id, 0);
                    if (synth == null) throw new IOException("Missing scenery sound " + id);
                    writeEffect(temporary, synth.toPcmSound(), kind.equals("loops"));
                }
                Files.move(temporary, destination);
            } finally {
                Files.deleteIfExists(temporary);
            }
        }
    }
}
