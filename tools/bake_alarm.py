"""時計アプリのアラームの音（default_user_space/system/media/alarm.wav）を作る。python3 tools/bake_alarm.py"""
import math
import os
import struct
import wave

RATE = 16000
LENGTH = 1.0                      # 1回ぶん（秒）。アプリが繰り返す
BEEPS = (0, 0.12, 0.24, 0.36)     # 鳴り始め（秒）
BEEP = 0.075                      # 1音の長さ（秒）
TONES = ((1047, 0.45), (2093, 0.3), (3140, 0.1))  # 高さ（Hz）と大きさ
EDGE = 0.005                      # 音の端をなめらかにする長さ（秒）

samples = [0] * int(RATE * LENGTH)
for start in BEEPS:
    for i in range(int(RATE * BEEP)):
        t = i / RATE
        edge = min(1, t / EDGE, (BEEP - t) / EDGE)
        samples[int(RATE * start) + i] = round(32767 * edge * sum(level * math.sin(2 * math.pi * hz * t) for hz, level in TONES))

path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../default_user_space/system/media/alarm.wav")
os.makedirs(os.path.dirname(path), exist_ok=True)
with wave.open(path, "wb") as out:
    out.setnchannels(1)
    out.setsampwidth(2)
    out.setframerate(RATE)
    out.writeframes(struct.pack(f"<{len(samples)}h", *samples))
