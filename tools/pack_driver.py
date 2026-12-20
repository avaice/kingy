"""Turn a driver ELF (drivers/) into the file the kernel loads (kernel/src/drivers.rs)."""

import struct

MAGIC = b"KDRV"  # crates/driver/src/abi.rs と同じ
HEAD_SIZE = 512  # カーネルが最初に読む大きさ。ID まではここに収める
PT_LOAD, PT_DYNAMIC = 1, 2
DT_JMPREL, DT_RELA, DT_RELASZ, DT_REL, DT_RELSZ, DT_RELR = 23, 7, 8, 17, 18, 36
RELATIVE = 8  # R_X86_64_RELATIVE と R_386_RELATIVE


def pack(elf):
    """Return the driver file without its signature."""
    if elf[:4] != b"\x7fELF" or elf[4] not in (1, 2):
        raise SystemExit("The driver is not an ELF file")
    wide = elf[4] == 2
    word = "Q" if wide else "I"
    entry, phoff = struct.unpack_from("<" + word * 2, elf, 24)
    phentsize, phnum = struct.unpack_from("<HH", elf, 54 if wide else 42)

    # メモリに置かれる部分を、0 番地から並べる
    image = bytearray()
    memory = 0
    dynamic = b""
    for index in range(phnum):
        at = phoff + index * phentsize
        if wide:
            kind, _, offset, vaddr, _, filesz, memsz = struct.unpack_from("<IIQQQQQ", elf, at)
        else:
            kind, offset, vaddr, _, filesz, memsz = struct.unpack_from("<IIIIII", elf, at)
        if kind == PT_LOAD:
            image.extend(bytes(max(0, vaddr + filesz - len(image))))
            image[vaddr:vaddr + filesz] = elf[offset:offset + filesz]
            memory = max(memory, vaddr + memsz)
        elif kind == PT_DYNAMIC:
            dynamic = elf[offset:offset + filesz]

    # 置いた番地を足す場所。足される値は、その場所に書いておく
    tags = dict(struct.iter_unpack("<" + word * 2, dynamic))
    if DT_JMPREL in tags or DT_RELR in tags:
        raise SystemExit("The driver has unsupported relocations")
    relocs = []
    size = 8 if wide else 4
    if wide:
        table = image[tags.get(DT_RELA, 0):][:tags.get(DT_RELASZ, 0)]
        for offset, info, addend in struct.iter_unpack("<QQq", table):
            if info & 0xFFFFFFFF != RELATIVE:
                raise SystemExit("The driver has unsupported relocations")
            struct.pack_into("<q", image, offset, addend)
            relocs.append(offset)
    else:
        table = image[tags.get(DT_REL, 0):][:tags.get(DT_RELSZ, 0)]
        for offset, info in struct.iter_unpack("<II", table):
            if info & 0xFF != RELATIVE:
                raise SystemExit("The driver has unsupported relocations")
            relocs.append(offset)
    if any(offset + size > len(image) for offset in relocs):
        raise SystemExit("The driver has a relocation outside its image")

    # driver! が先頭に置いた見出し
    if image[:4] != MAGIC:
        raise SystemExit("driver! is missing")
    version, device_class, id_count = struct.unpack_from("<III", image, 4)
    ids = bytes(image[16:16 + id_count * 4])
    head = struct.pack(
        "<4s8I", MAGIC, version, size * 8, device_class, entry, len(image), memory, len(relocs), id_count
    ) + ids
    if len(head) > HEAD_SIZE:
        raise SystemExit("The driver has too many device IDs")
    return head + bytes(image) + struct.pack(f"<{len(relocs)}I", *relocs)
