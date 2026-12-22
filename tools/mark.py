"""2つの PNG（8 ビットの RGB・RGBA）を比べ、違う場所を赤い枠で囲む"""
import struct
import zlib

CELL = 8  # この大きさのマスごとに比べる
NEAR = 2  # このマス数まで離れた違いは、1つの枠にまとめる
GAP, WIDTH, RED = 2, 2, (230, 0, 0)


def read(path):
    """(幅, 高さ, RGB の行)"""
    data, at, body = path.read_bytes(), 8, b""
    while at < len(data):
        size, kind = struct.unpack(">I4s", data[at:at + 8])
        chunk = data[at + 8:at + 8 + size]
        if kind == b"IHDR":
            width, height, depth, color, _, _, interlace = struct.unpack(">IIBBBBB", chunk)
            if depth != 8 or color not in (2, 6) or interlace:
                raise ValueError(f"{path}: 読めない形式の PNG です")
        elif kind == b"IDAT":
            body += chunk
        at += size + 12
    step = 4 if color == 6 else 3
    raw, length = zlib.decompress(body), width * step
    rows, above = [], bytearray(length)
    for y in range(height):
        start = y * (length + 1)
        kind, row = raw[start], bytearray(raw[start + 1:start + 1 + length])
        for i in range(length) if kind else ():
            left = row[i - step] if i >= step else 0
            up = above[i]
            if kind == 1:
                guess = left
            elif kind == 2:
                guess = up
            elif kind == 3:
                guess = (left + up) // 2
            else:
                corner = above[i - step] if i >= step else 0
                p = left + up - corner
                guess = min((left, up, corner), key=lambda v: abs(p - v))
            row[i] = (row[i] + guess) & 255
        above = row
        if step == 4:
            row = bytearray(b for x in range(0, length, 4) for b in row[x:x + 3])
        rows.append(row)
    return width, height, rows


def write(path, width, height, rows):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    raw = b"".join(b"\0" + row for row in rows)
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b""))


def boxes(before, after):
    """違う場所の (左, 上, 右, 下)"""
    width, height, old = before
    new = after[2]
    cells = {}
    for y in range(height):
        if old[y] == new[y]:
            continue
        for x in range(width):
            if old[y][x * 3:x * 3 + 3] != new[y][x * 3:x * 3 + 3]:
                key = (x // CELL, y // CELL)
                l, t, r, b = cells.get(key, (x, y, x + 1, y + 1))
                cells[key] = (min(l, x), min(t, y), max(r, x + 1), max(b, y + 1))
    found = []
    while cells:
        key, box = cells.popitem()
        queue = [key]
        while queue:
            cx, cy = queue.pop()
            for other in [(cx + dx, cy + dy) for dx in range(-NEAR, NEAR + 1) for dy in range(-NEAR, NEAR + 1)]:
                if other in cells:
                    l, t, r, b = cells.pop(other)
                    box = (min(box[0], l), min(box[1], t), max(box[2], r), max(box[3], b))
                    queue.append(other)
        found.append(box)
    return found


def mark(before, after, out):
    """after に枠を描いて out に書く。大きさが違うときは、そのまま写す"""
    old, new = read(before), read(after)
    width, height, rows = new
    if old[:2] == new[:2]:
        for l, t, r, b in boxes(old, new):
            l, t, r, b = max(l - GAP - WIDTH, 0), max(t - GAP - WIDTH, 0), min(r + GAP + WIDTH, width), min(b + GAP + WIDTH, height)
            for y in range(t, b):
                edge = y < t + WIDTH or y >= b - WIDTH
                for x in range(l, r) if edge else [*range(l, l + WIDTH), *range(r - WIDTH, r)]:
                    rows[y][x * 3:x * 3 + 3] = bytes(RED)
    write(out, width, height, rows)
