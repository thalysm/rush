"""Gera src/unicode/tables.rs a partir do `unicodedata` do Python.

Tabelas compactas para o motor JS (sem dependências externas):
- categoria geral (inícios de faixa + categoria), para \\p{L}, \\p{Lu}...;
- classe de combinação canônica e decomposições (canônicas e de
  compatibilidade) e pares de composição, para String.prototype.normalize.

Scripts e propriedades binárias: tools/gen_scripts.js.

Uso: python tools/gen_unicode.py  (a partir de crates/rush-js)
"""
import sys
import unicodedata as u

CATS = ["Lu", "Ll", "Lt", "Lm", "Lo", "Mn", "Mc", "Me", "Nd", "Nl", "No",
        "Pc", "Pd", "Ps", "Pe", "Pi", "Pf", "Po", "Sm", "Sc", "Sk", "So",
        "Zs", "Zl", "Zp", "Cc", "Cf", "Cs", "Co", "Cn"]
CI = {c: i for i, c in enumerate(CATS)}

MAX = 0x110000


def gc_table():
    starts, cats = [], []
    prev = None
    for cp in range(MAX):
        c = CI[u.category(chr(cp))]
        if c != prev:
            starts.append(cp)
            cats.append(c)
            prev = c
    return starts, cats


def ccc_table():
    out = []
    cur = None
    for cp in range(MAX):
        c = u.combining(chr(cp))
        if cur and c == cur[2] and cp == cur[1] + 1:
            cur[1] = cp
            continue
        if cur:
            out.append(tuple(cur))
            cur = None
        if c:
            cur = [cp, cp, c]
    if cur:
        out.append(tuple(cur))
    return out


def decomp_table():
    entries = []
    pool = []
    for cp in range(MAX):
        if 0xAC00 <= cp <= 0xD7A3:
            continue  # Hangul: algorítmico
        d = u.decomposition(chr(cp))
        if not d:
            continue
        compat = d.startswith("<")
        parts = d.split()
        if compat:
            parts = parts[1:]
        chars = [int(p, 16) for p in parts]
        off = len(pool)
        pool.extend(chars)
        entries.append((cp, off, len(chars), compat))
    return entries, pool


def compose_table():
    out = []
    for cp in range(MAX):
        if 0xAC00 <= cp <= 0xD7A3:
            continue
        d = u.decomposition(chr(cp))
        if not d or d.startswith("<"):
            continue
        parts = [int(p, 16) for p in d.split()]
        if len(parts) != 2:
            continue
        if u.normalize("NFC", u.normalize("NFD", chr(cp))) != chr(cp):
            continue
        if u.combining(chr(parts[0])) != 0:
            continue
        out.append((parts[0], parts[1], cp))
    out.sort()
    return out


def arr(name, ty, vals, per=16):
    lines = [f"pub(crate) static {name}: [{ty}; {len(vals)}] = ["]
    for i in range(0, len(vals), per):
        lines.append("    " + ", ".join(str(v) for v in vals[i:i + per]) + ",")
    lines.append("];")
    return "\n".join(lines)


def main():
    starts, cats = gc_table()
    ccc = ccc_table()
    dec, pool = decomp_table()
    comp = compose_table()
    o = []
    o.append("//! Tabelas Unicode geradas por tools/gen_unicode.py (Unicode %s)." % u.unidata_version)
    o.append("//! Não edite à mão.")
    o.append("")
    o.append("#![allow(clippy::unreadable_literal)]")
    o.append("")
    o.append("pub(crate) const CATS: [&str; %d] = [%s];" % (len(CATS), ", ".join('"%s"' % c for c in CATS)))
    o.append(arr("GC_START", "u32", starts))
    o.append(arr("GC_CAT", "u8", cats, 32))
    o.append(arr("CCC", "(u32, u32, u8)", ["(%d, %d, %d)" % t for t in ccc], 6))
    o.append(arr("DECOMP_CP", "u32", [e[0] for e in dec]))
    # offset (16 bits) << 8 | len << 1 | compat
    o.append(arr("DECOMP_INFO", "u32", [(e[1] << 8) | (e[2] << 1) | (1 if e[3] else 0) for e in dec]))
    o.append(arr("DECOMP_POOL", "u32", pool))
    o.append(arr("COMPOSE", "(u32, u32, u32)", ["(%d, %d, %d)" % t for t in comp], 6))
    path = "src/unicode/tables.rs"
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(o) + "\n")
    print("ok", len(starts), len(ccc), len(dec), len(pool), len(comp), file=sys.stderr)


main()
