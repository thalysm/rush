"""Gera src/unicode/props.bin e src/unicode/props.rs (propriedades de `\\p{...}`).

A fonte são os testes gerados do test262
(test/built-ins/RegExp/property-escapes/generated), que listam, para cada
propriedade que o ECMA-262 exige, todos os nomes aceitos e o conjunto exato de
code points da versão corrente do Unicode. Assim a tabela cobre exatamente o
que a especificação pede e muda junto com ela.

Uso: python -I tools/gen_unicode_props.py <raiz do test262>  (em crates/rush-js)

Formato de props.bin: para cada propriedade, `n` faixas em varint LEB128, cada
uma (início - fim anterior, tamanho - 1). As propriedades de strings vêm como
sequências UTF-8 separadas por \\n.
"""
import json
import os
import re
import sys

CATS = ["Lu", "Ll", "Lt", "Lm", "Lo", "Mn", "Mc", "Me", "Nd", "Nl", "No",
        "Pc", "Pd", "Ps", "Pe", "Pi", "Pf", "Po", "Sm", "Sc", "Sk", "So",
        "Zs", "Zl", "Zp", "Cc", "Cf", "Cs", "Co", "Cn"]


def varint(n):
    out = bytearray()
    while n >= 0x80:
        out.append(n & 0x7F | 0x80)
        n >>= 7
    out.append(n)
    return bytes(out)


def parse(path):
    s = open(path, encoding="utf-8").read()
    a = s.index("const matchSymbols")
    b = s.find("const nonMatchSymbols", a)
    pos = s[a:b if b > 0 else len(s)]
    body = pos[:pos.index("});")]
    lone = body[body.index("loneCodePoints"):body.index("ranges:")]
    r = [(int(x, 16), int(x, 16)) for x in re.findall(r"0x([0-9A-F]+)", lone)]
    r += [(int(x, 16), int(y, 16))
          for x, y in re.findall(r"\[0x([0-9A-F]+), 0x([0-9A-F]+)\]", body[body.index("ranges:"):])]
    r.sort()
    out = []
    for x, y in r:
        if out and x <= out[-1][1] + 1:
            out[-1][1] = max(out[-1][1], y)
        else:
            out.append([x, y])
    names = re.findall(r"/\^\\p\{([^}]+)\}\+\$/u", pos)
    return names, out


def main():
    root = os.path.join(sys.argv[1], "test/built-ins/RegExp/property-escapes/generated")
    version = None
    blob = bytearray()
    kinds = {"bin": [], "sc": [], "scx": []}
    gc = [None] * len(CATS)
    for f in sorted(os.listdir(root)):
        if not f.endswith(".js"):
            continue
        if version is None:
            version = re.search(r"Unicode v([\d.]+)", open(os.path.join(root, f), encoding="utf-8").read()).group(1)
        names, ranges = parse(os.path.join(root, f))
        if f.startswith("General_Category_-_"):
            for n in names:
                if n in CATS:
                    gc[CATS.index(n)] = ranges
            continue
        if f.startswith("Script_-_"):
            kind, vals = "sc", [n.split("=")[1] for n in names if n.startswith("sc=")]
        elif f.startswith("Script_Extensions_-_"):
            kind, vals = "scx", [n.split("=")[1] for n in names if n.startswith("scx=")]
        else:
            kind, vals = "bin", names
        off, prev = len(blob), 0
        for x, y in ranges:
            blob += varint(x - prev) + varint(y - x)
            prev = y
        for v in dict.fromkeys(vals):
            kinds[kind].append((v, off, len(ranges)))
    strings = []
    sroot = os.path.join(root, "strings")
    for f in sorted(os.listdir(sroot)):
        if "-negative-" in f or f == "RGI_Emoji.js":
            continue
        s = open(os.path.join(sroot, f), encoding="utf-8").read()
        lst = s[s.index("matchStrings: [") + 15:s.index("]", s.index("matchStrings: ["))]
        lst = re.sub(r"\\x([0-9A-F]{2})", r"\\u00\1", lst)
        lst = re.sub(r"\\u\{([0-9A-F]+)\}", lambda m: chr(int(m.group(1), 16)), lst)
        seqs = json.loads("[" + lst.strip().rstrip(",") + "]")
        off = len(blob)
        blob += "\n".join(seqs).encode("utf-8")
        strings.append((f[:-3], off, len(blob) - off))
    # Categoria geral: uma sequência de faixas com a categoria de cada uma.
    runs = sorted((x, y, i) for i, rs in enumerate(gc) for x, y in rs)
    assert runs[0][0] == 0 and runs[-1][1] == 0x10FFFF
    assert all(p[1] + 1 == q[0] for p, q in zip(runs, runs[1:]))
    with open("src/unicode/props.bin", "wb") as fh:
        fh.write(blob)
    o = ["//! Propriedades de `\\p{...}` geradas por tools/gen_unicode_props.py (Unicode %s)." % version,
         "//! Não edite à mão.", "",
         "/// (nome, deslocamento em `DATA`, número de faixas), por nome.",
         "pub(crate) type Prop = (&'static str, u32, u32);", "",
         'pub(crate) static DATA: &[u8] = include_bytes!("props.bin");', ""]
    for const, k in (("BINARY", "bin"), ("SCRIPT", "sc"), ("SCRIPT_EXT", "scx")):
        v = sorted(kinds[k])
        o.append("pub(crate) static %s: [Prop; %d] = [" % (const, len(v)))
        o += ['    ("%s", %d, %d),' % t for t in v]
        o.append("];")
    o.append("/// Propriedades de strings: (nome, deslocamento, bytes) das sequências.")
    o.append("pub(crate) static STRINGS: [Prop; %d] = [" % len(strings))
    o += ['    ("%s", %d, %d),' % t for t in strings]
    o.append("];")
    for name, ty, vals, per in (("GC_START", "u32", [r[0] for r in runs], 16), ("GC_CAT", "u8", [r[2] for r in runs], 32)):
        o.append("pub(crate) static %s: [%s; %d] = [" % (name, ty, len(vals)))
        for i in range(0, len(vals), per):
            o.append("    " + ", ".join(map(str, vals[i:i + per])) + ",")
        o.append("];")
    with open("src/unicode/props.rs", "w", encoding="utf-8", newline="\n") as fh:
        fh.write("\n".join(o) + "\n")
    print("Unicode", version, {k: len(v) for k, v in kinds.items()}, strings, len(blob), "bytes")


main()
