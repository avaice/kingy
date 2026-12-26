#!/usr/bin/env python3
"""Bake FluidR3Mono_GM2-315.SF2 into KingyGM's compact instrument bank.

Source: https://deb.debian.org/debian/pool/main/f/fluidr3mono-gm-soundfont/
Archive: fluidr3mono-gm-soundfont_2.315.orig.tar.xz
SF2 SHA-256: c870bc97cb06a4f5568f9c0fd1c31888193b92e3626cc1d904fa50199b8ca226
"""
import argparse
from array import array
import math
from pathlib import Path
import struct
import sys

# Creative SoundFont 2.04, section 8.1. These generators describe the GM bank.
START, END, LOOP_START, LOOP_END = 0, 1, 2, 3
COARSE_START, MOD_PITCH, VIB_PITCH, FILTER, RESONANCE, FILTER_DEPTH = 4, 5, 6, 8, 9, 11
FILTER_ATTACK, FILTER_HOLD, FILTER_DECAY, FILTER_SUSTAIN, FILTER_RELEASE = 26, 27, 28, 29, 30
COARSE_END, CHORUS, REVERB, PAN = 12, 15, 16, 17
DELAY, ATTACK, HOLD, DECAY, SUSTAIN, RELEASE = 33, 34, 35, 36, 37, 38
INSTRUMENT, KEYS, VELOCITIES, COARSE_LOOP_START = 41, 43, 44, 45
FIXED_KEY, FIXED_VELOCITY, ATTENUATION, COARSE_LOOP_END = 46, 47, 48, 50
COARSE_TUNE, FINE_TUNE, SAMPLE, LOOP_MODE, SCALE, EXCLUSIVE, ROOT = 51, 52, 53, 54, 56, 57, 58
STEPS = (
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41,
    45, 50, 55, 60, 66, 73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190,
    209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724,
    796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484,
    7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818,
    18500, 20350, 22385, 24623, 27086, 29794, 32767,
)
STEP_ADJUST = (-1, -1, -1, -1, 2, 4, 6, 8)
OUTPUT_RATE = 48000
# Longest parts kept from each recording, in seconds.
ONE_SHOT_SECONDS = 4
ATTACK_SECONDS = 1
LOOP_SECONDS = 1
SILENCE_DB = -60
PICKED_BASS = 34  # GM program 35, counted from zero in the file.
# Synth Strings 1–2 and Brass Section.
RELEASE_LIMIT_MS = {50: 580, 51: 580, 61: 300}
# Grand piano, electric piano 2, steel-string guitar and fretless bass.
# Their quiet loops come after the audible decay of the recordings.
KEEP_RECORDED_DECAY = {0, 5, 25, 35}
# String Ensemble 1–2 repeat audibly when their 1–3 s loops are cut short.
KEEP_WHOLE_LOOP = {48, 49}
# The mono string recordings need the chorus to spread across the stereo field.
CHORUS_SEND = {48: 800, 49: 800}
# Seat the strings like an orchestra: high notes left, low notes right (0.1% units).
KEY_SPREAD = {48: 350, 49: 350}
# FluidR3 sets its attenuations for EMU hardware, which applies 0.4 of the SoundFont value.
ATTENUATION_SCALE = 0.4
# Drum kits in GM2 and GS numbering.
KITS = (0, 8, 16, 24, 25, 32, 40, 48)
# The TR-808 kit is recorded louder than the others (dB).
KIT_LEVELS = {25: -6}
# Synth Bass 2 is deep but has almost no overtones for a filter to shape,
# so layer one of the two detuned saw waves over it: program, level (dB).
LAYERS = {39: (81, 6)}
# KingyGM's own filter movement, for the brass and the saw layer that FluidR3 leaves static:
# cutoff (cents), resonance (0.1 dB), depth (cents), attack, decay, release (ms), sustain.
SAW_LAYER_FILTER = (6000, 110, 4200, 1, 450, 200, 0.35)
SYNTH_FILTERS = {
    61: (9900, 0, 2400, 45, 600, 200, 0.60),
    62: (7600, 50, 4300, 45, 800, 250, 0.55),
    63: (7100, 40, 4200, 90, 1200, 300, 0.60),
}
# Loudness corrections in dB for programs 0-119, leaving out the sound effects.
# Each moves the K-weighted level of the loudest 0.4 s of four notes 70% closer to
# a target: 3 dB above the median for basses, 2 dB for brass and leads, 1 dB below it for
# plucked, struck and pad sounds, and the median itself for the others.
LEVELS = dict(enumerate((
    1.5, 1.5, 1.5, 1.5, -2.5, 1, 1, 1, 1, 2, -1, -1.5, 0, 5, 0, 4.5,
    0.5, -2.5, 0, 0.5, 0.5, 2, 1.5, 1.5, 0.5, 2.5, 2, -2, 2, -2, 0.5, -2,
    0, 1, 4.5, 0, 2.5, 2.5, 3, -4.5, 0, 0, 0.5, 1, 0, 0, -1, 4.5,
    -1.5, -1.5, -4.5, -3, 1, -1, 0.5, 1.5, 1, -3, -4.5, -0.5, 0, 1.5, 2, 2,
    -1.5, -3, -1, 0, -1, 2.5, -0.5, 0, -1, -1, -1, -1, -2, -4, -5.5, -3.5,
    -2, -2, 2.5, -5, -4.5, -3.5, 5, -0.5, -2.5, 4.5, -0.5, -1.5, -2, -6, -0.5, -3.5,
    -4.5, 1, 0.5, 0, -1, 6, 1, -0.5, 0, -0.5, 5, 1, 2, -1, -1, -2,
    0, 6, 0, 6, 0.5, 3.5, -5, 5,
)))


def spread(program, key_min, key_max):
    amount = KEY_SPREAD.get(program, 0)
    center = (max(key_min, 36) + min(key_max, 96)) / 2
    return round(amount * max(-1, min(1, (66 - center) / 30)))


def chunks(data):
    offset = 0
    while offset < len(data):
        tag, length = struct.unpack_from("<4sI", data, offset)
        body = offset + 8
        if body + length > len(data):
            raise ValueError("truncated RIFF chunk")
        yield tag, data[body:body + length]
        offset = body + length + length % 2


def zones(headers, bags, generators, id_generator):
    groups = []
    for start, end in zip(headers, headers[1:]):
        global_zone = {}
        local_zones = []
        for index in range(start, end):
            zone = dict(generators[bags[index][0]:bags[index + 1][0]])
            if index == start and id_generator not in zone:
                global_zone = zone
            else:
                local_zones.append(global_zone | zone)
        groups.append(local_zones)
    return groups


def compare_ranges(preset, instrument, op):
    first, second = preset.get(op, 0x7f00), instrument.get(op, 0x7f00)
    return max(first & 255, second & 255), min(first >> 8, second >> 8)


def resample(pcm, count):
    if len(pcm) == count:
        return pcm
    # Downsampling averages neighboring points before sampling them.
    result = array("h")
    for out in range(count):
        begin = out * len(pcm) // count
        end = max(begin + 1, (out + 1) * len(pcm) // count)
        result.append(round(sum(pcm[begin:end]) / (end - begin)))
    return result


def blend(left, right):
    length = len(left)
    return array("h", ((a * (length - i) + b * i) // length
                       for i, (a, b) in enumerate(zip(left, right))))


def compact(pcm, first, last, rate):
    if first == last:
        # Keep a one-shot until it decays to silence.
        floor = max(map(abs, pcm), default=0) * 10 ** (SILENCE_DB / 20)
        end = len(pcm)
        while end > 1 and abs(pcm[end - 1]) <= floor:
            end -= 1
        end = min(len(pcm), end + rate // 100, int(rate * ONE_SHOT_SECONDS))
        pcm = pcm[:end]
        fade = min(len(pcm) // 2, rate // 20)
        if fade:
            pcm[-fade:] = blend(pcm[-fade:], array("h", [0]) * fade)
        return pcm, len(pcm), len(pcm)
    attack_end = min(first, int(rate * ATTACK_SECONDS))
    loop_length = min(last - first, int(rate * LOOP_SECONDS))
    if attack_end == first and loop_length == last - first:
        return pcm[:last + rate // 25], first, last

    # Keep the attack and join it to a section of the original sustain.
    # Crossfade the joins where the full SoundFont loop does not fit.
    attack = pcm[:attack_end]
    loop = pcm[first:first + loop_length]
    if loop_length < last - first:
        fade = min(loop_length // 4, rate // 40)
        if fade:
            loop[:fade] = blend(pcm[first + loop_length:first + loop_length + fade], loop[:fade]) \
                if first + loop_length + fade <= last else blend(pcm[last - fade:last], loop[:fade])
    fade = min(len(attack) // 2, len(loop) // 2, rate // 50)
    if fade and attack_end != first:
        attack[-fade:] = blend(attack[-fade:], loop[-fade:])
    return attack + loop, len(attack), len(attack) + len(loop)


def encode_adpcm(pcm):
    predictor = pcm[0]
    index = 0
    peak = max((abs(b - a) for a, b in zip(pcm[:16], pcm[1:16])), default=0)
    while index < 88 and STEPS[index] < peak // 3:
        index += 1
    result = bytearray(struct.pack("<hB", predictor, index))
    for position, sample in enumerate(pcm[1:]):
        step = STEPS[index]
        error = sample - predictor
        sign = 8 if error < 0 else 0
        error = abs(error)
        code = min(7, error * 4 // step)
        delta = step >> 3
        delta += step if code & 4 else 0
        delta += step >> 1 if code & 2 else 0
        delta += step >> 2 if code & 1 else 0
        predictor = max(-32768, min(32767, predictor + (-delta if sign else delta)))
        index = max(0, min(88, index + STEP_ADJUST[code]))
        if position % 2 == 0:
            result.append(sign | code)
        else:
            result[-1] |= (sign | code) << 4
    return result


class Bank:
    def __init__(self, source, max_rate):
        self.data = source
        self.max_rate = max_rate
        self.samples = []
        self.sample_index = {}
        self.regions = []
        self.filters = {}

    def add_sample(self, start, end, loop_start, loop_end, rate, keep_decay):
        key = (start, end, loop_start, loop_end, rate, keep_decay)
        if key in self.sample_index:
            return self.sample_index[key]
        target_rate = min(rate, self.max_rate)
        source = array("h")
        source.frombytes(self.data[start * 2:end * 2])
        if sys.byteorder != "little":
            source.byteswap()
        first_loop, last_loop = loop_start - start, loop_end - start
        if not keep_decay:
            source, first_loop, last_loop = compact(source, first_loop, last_loop, rate)
        # Resample the attack, loop and tail separately to preserve the loop endpoints.
        segments = (0, first_loop, last_loop, len(source))
        pcm = array("h")
        boundaries = [0]
        for first, last in zip(segments, segments[1:]):
            part = source[first:last]
            count = max(1, round(len(part) * target_rate / rate)) if part else 0
            pcm.extend(resample(part, count))
            boundaries.append(len(pcm))
        if len(pcm) == 1:
            pcm.append(0)
        index = len(self.samples)
        self.samples.append((len(pcm), encode_adpcm(pcm)))
        result = (index, target_rate, boundaries[1], boundaries[2])
        self.sample_index[key] = result
        return result

    def add_filter(self, gen, frames, motion):
        if motion:
            cutoff, resonance, depth, attack, decay, release, sustain = motion
            times = [value * OUTPUT_RATE // 1000 for value in (attack, 0, decay, release)]
        else:
            cutoff, resonance = gen(FILTER, 13500), max(0, gen(RESONANCE))
            depth = max(-12000, min(12000, gen(FILTER_DEPTH)))
            sustain = 1 - max(0, min(1000, gen(FILTER_SUSTAIN))) / 1000
            times = [frames(FILTER_ATTACK, 1), frames(FILTER_HOLD, 0), frames(FILTER_DECAY, 1), frames(FILTER_RELEASE, 1)]
            if not depth:
                times, sustain = [1, 0, 1, 1], 1
        cutoff = max(1500, min(13500, cutoff))
        packed = struct.pack("<3h4If", cutoff, resonance, depth, *times, sustain)
        return self.filters.setdefault(packed, len(self.filters))

    def add_region(self, preset, instrument, sample, program, level, motion):
        key_min, key_max = compare_ranges(preset, instrument, KEYS)
        vel_min, vel_max = compare_ranges(preset, instrument, VELOCITIES)
        if key_min > key_max or vel_min > vel_max:
            return
        keep_decay = program in KEEP_RECORDED_DECAY
        keep_whole = keep_decay or program in KEEP_WHOLE_LOOP

        def gen(op, default=0):
            return instrument.get(op, default) + preset.get(op, 0)

        def frames(op, minimum):
            value = gen(op, -12000)
            seconds = 0 if value <= -12000 else 2 ** (value / 1200)
            return max(minimum, min(OUTPUT_RATE * 8, round(seconds * OUTPUT_RATE)))

        _, start, end, loop_start, loop_end, rate, root, correction, _, sample_type = sample
        if sample_type & 0x8010 or not rate:
            raise ValueError("expected an uncompressed, non-ROM SF2 sample")
        start += gen(START) + gen(COARSE_START) * 32768
        end += gen(END) + gen(COARSE_END) * 32768
        loop_start += gen(LOOP_START) + gen(COARSE_LOOP_START) * 32768
        loop_end += gen(LOOP_END) + gen(COARSE_LOOP_END) * 32768
        mode = gen(LOOP_MODE) & 3
        if mode not in (1, 3) or not start <= loop_start < loop_end <= end:
            mode = 0
            loop_start = loop_end = end
        if mode == 1:
            end = loop_end
        if mode == 0:
            if not keep_decay:
                end = min(end, start + int(rate * ONE_SHOT_SECONDS))
            loop_start = loop_end = end
        if not 0 <= start < end <= len(self.data) // 2:
            raise ValueError("invalid SoundFont sample offsets")
        index, target_rate, first, last = self.add_sample(
            start, end, loop_start, loop_end, rate, keep_decay=keep_whole,
        )
        if not mode:
            first = last = 0
        root = instrument.get(ROOT, root if root <= 127 else 60)
        scale = gen(SCALE, 100)
        pitch = -root * scale + correction + gen(COARSE_TUNE) * 100 + gen(FINE_TUNE)
        pitch += round(1200 * math.log2(target_rate / OUTPUT_RATE))
        cutoff = min(20_000, 8.176 * 2 ** (gen(FILTER, 13500) / 1200))
        hold = frames(HOLD, 0)
        decay = frames(DECAY, 1)
        sustain = 10 ** (-max(0, gen(SUSTAIN)) / 200)
        release = frames(RELEASE, 128)
        if program == PICKED_BASS:
            # Keep the pick attack and bring the body down quickly on short notes.
            hold = min(hold, 15 * OUTPUT_RATE // 1000)
            decay = min(decay, 78 * OUTPUT_RATE // 1000)
            sustain = 0.48
        if program in RELEASE_LIMIT_MS:
            release = min(release, RELEASE_LIMIT_MS[program] * OUTPUT_RATE // 1000)
        self.regions.append(struct.pack(
            "<H8B3h7I5f2hH", index, key_min, key_max, vel_min, vel_max, mode,
            instrument.get(EXCLUSIVE, 0), instrument.get(FIXED_KEY, 255),
            instrument.get(FIXED_VELOCITY, 255), pitch, scale,
            max(-500, min(500, gen(PAN) + spread(program, key_min, key_max))), first, last,
            frames(ATTACK, 64), decay, release, frames(DELAY, 0), hold, sustain,
            min(4, 10 ** ((level - ATTENUATION_SCALE * max(0, gen(ATTENUATION)) / 10) / 20)),
            1 - math.exp(-2 * math.pi * cutoff / OUTPUT_RATE),
            min(1, max(0, gen(REVERB) / 1000)),
            min(1, max(0, (gen(CHORUS) + CHORUS_SEND.get(program, 0)) / 1000)),
            gen(MOD_PITCH), gen(VIB_PITCH), self.add_filter(gen, frames, motion),
        ))

    def build(self, header, presets, instruments, samples):
        programs = {(bank, program): zones for (_, program, bank, *_), zones in zip(header, presets)}
        offsets = [0]
        for bank, program in [(0, i) for i in range(128)] + [(128, kit) for kit in KITS]:
            start = len(self.regions)
            gm_program = program if bank == 0 else None
            level = LEVELS.get(program, 0) if bank == 0 else KIT_LEVELS.get(program, 0)

            def add(pairs, level, motion):
                for preset, instrument in pairs:
                    self.add_region(preset, instrument, samples[instrument[SAMPLE]], gm_program, level, motion)

            def zones(program):
                return [(preset, instrument) for preset in programs[bank, program]
                        for instrument in instruments[preset[INSTRUMENT]]]

            add(zones(program), level, SYNTH_FILTERS.get(gm_program))
            if gm_program in LAYERS:
                source, layer_level = LAYERS[gm_program]
                layer = {instrument.get(KEYS): (preset | {PAN: 0}, instrument | {PAN: 0})
                         for preset, instrument in zones(source)}
                add(layer.values(), level + layer_level, SAW_LAYER_FILTER)
            if len(self.regions) == start:
                raise ValueError(f"missing preset {bank}:{program}")
            if bank == 0:
                self.extend_key_ranges(start)
            elif program != KITS[0]:
                self.fill_missing_drums(start, offsets[128:130])
            offsets.append(len(self.regions))

        blob = bytearray(struct.pack("<4s4I", b"KGM2", len(self.regions), len(self.samples), len(self.filters), len(KITS)))
        blob.extend(bytes(KITS))
        blob.extend(struct.pack(f"<{len(offsets)}I", *offsets))
        blob.extend(b"".join(self.filters))
        blob.extend(b"".join(self.regions))
        for count, encoded in self.samples:
            blob.extend(struct.pack("<I", count))
            blob.extend(encoded)
        return blob

    def fill_missing_drums(self, start, standard):
        # Borrow the notes that a kit leaves out from the standard kit, which comes first.
        covered = {key for region in self.regions[start:] for key in range(region[2], region[3] + 1)}
        for region in self.regions[standard[0]:standard[1]]:
            for key in set(range(region[2], region[3] + 1)) - covered:
                self.regions.append(region[:2] + bytes([key, key]) + region[4:])

    def extend_key_ranges(self, start):
        # Some instruments in FluidR3Mono leave the extreme MIDI notes unassigned.
        # Transpose the outermost samples to cover those notes.
        low = min(region[2] for region in self.regions[start:])
        high = max(region[3] for region in self.regions[start:])
        for index in range(start, len(self.regions)):
            region = bytearray(self.regions[index])
            if region[2] == low:
                region[2] = 0
            if region[3] == high:
                region[3] = 127
            self.regions[index] = region


def bake(source, max_rate):
    if bytes(source[:4]) != b"RIFF" or bytes(source[8:12]) != b"sfbk":
        raise ValueError("expected a SoundFont 2 file")
    lists = {bytes(body[:4]): dict(chunks(body[4:])) for tag, body in chunks(source[12:]) if tag == b"LIST"}
    if struct.unpack_from("<H", lists[b"INFO"][b"ifil"])[0] != 2:
        raise ValueError("expected an uncompressed SoundFont 2 file")
    pdta = lists[b"pdta"]

    def table(tag, layout):
        return list(struct.iter_unpack(layout, pdta[tag]))

    header = table(b"phdr", "<20sHHHIII")
    presets = zones([row[3] for row in header], table(b"pbag", "<HH"), table(b"pgen", "<Hh"), INSTRUMENT)
    instruments = zones([row[1] for row in table(b"inst", "<20sH")],
                        table(b"ibag", "<HH"), table(b"igen", "<Hh"), SAMPLE)
    samples = table(b"shdr", "<20sIIIIIBbHH")
    return Bank(lists[b"sdta"][b"smpl"], max_rate).build(header, presets, instruments, samples)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--sample-rate", type=int, default=24000, choices=range(8000, 48001),
                        metavar="HZ", help="maximum encoded sample rate (default: 24000)")
    args = parser.parse_args()
    data = bake(memoryview(args.source.read_bytes()), args.sample_rate)
    args.output.write_bytes(data)
    print(f"{args.output}: {len(data):,} bytes")


if __name__ == "__main__":
    main()
