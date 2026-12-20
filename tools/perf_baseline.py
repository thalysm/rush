#!/usr/bin/env python3
"""Linha de base de desempenho do Rush em sites reais.

Para cada site, roda N vezes:

* `rush --shot <url> ... --isolated --js --idle-ms N` (renderer isolado, o
  mesmo caminho da janela) com `RUSH_PERF=1` e `RUSH_NET_LOG=1`, e lê do
  relatório: primeiro quadro, ociosa (rede e JS assentados), tempo de JS e
  quanto dele foi parser/compilação/coletor, estilo, layout, raster, heap do
  JS, memória privada do renderer e a CPU do renderer parado em primeiro e
  em segundo plano;
* `rush --bench-scroll <url> 1280 800 1 --isolated`: custo do quadro na
  rolagem.

Imprime a mediana de cada métrica e grava tudo em JSON. Com `--compare`,
mostra antes → depois contra um JSON anterior.

Uso:
    python -I tools/perf_baseline.py --label base --runs 5
    python -I tools/perf_baseline.py --label depois --runs 5 --compare bench/results/perf-base.json

Requisitos: Python 3.10+ (só biblioteca padrão) e o rush compilado em
release. Compile sem LTO para iterar rápido:
    CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 cargo build --release -p rush
"""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import re
import statistics
import subprocess
import sys
import tempfile
import time

ROOT = pathlib.Path(__file__).resolve().parent.parent
RESULTS = ROOT / "bench" / "results"
SITES = [
    ("tikritica", "https://tikritica.com"),
    ("tikritica-autores", "https://tikritica.com/autores"),
    ("atlastreino", "https://atlastreino.com"),
    ("wikipedia", "https://www.wikipedia.org"),
]

# (chave, rótulo, unidade)
METRICS = [
    ("first_frame_ms", "primeiro quadro (navegador)", "ms"),
    ("idle_ms", "ociosa (rede e JS assentados)", "ms"),
    ("js_ms", "JS total até ociosa", "ms"),
    ("parse_ms", "parser JS", "ms"),
    ("compile_ms", "compilação JS (topo + sob demanda)", "ms"),
    ("gc_ms", "coletor JS", "ms"),
    ("style_ms", "estilo", "ms"),
    ("layout_ms", "layout", "ms"),
    ("raster_ms", "raster", "ms"),
    ("js_heap_mb", "heap JS", "MB"),
    ("private_mb", "memória privada do renderer (assentada)", "MB"),
    ("bg_private_mb", "memória privada em segundo plano", "MB"),
    ("idle_cpu_pct", "CPU parada, primeiro plano", "%"),
    ("bg_cpu_pct", "CPU parada, segundo plano", "%"),
    ("idle_frames", "quadros na janela parada (primeiro plano)", "quadros"),
    ("idle_cpu_per_frame_ms", "CPU por quadro na janela parada", "ms"),
    ("scroll_p50_ms", "custo do quadro na rolagem p50", "ms"),
    ("scroll_p95_ms", "custo do quadro na rolagem p95", "ms"),
    ("scroll_fps", "quadros/s na rolagem", "q/s"),
]


def find_rush(explicit: str | None) -> pathlib.Path:
    if explicit:
        return pathlib.Path(explicit)
    for rel in ("target/release/rush.exe", "target/release/rush"):
        p = ROOT / rel
        if p.exists():
            return p
    sys.exit("rush não encontrado; compile com cargo build --release -p rush")


def num(pat: str, text: str, cast=float):
    m = re.search(pat, text)
    return cast(m.group(1)) if m else None


def parse_shot(text: str) -> dict:
    out: dict = {}
    doc = num(r"documento \(navegador\): ([\d.]+) ms", text)
    out["first_frame_ms"] = num(r"primeiro quadro: ([\d.]+) ms", text)
    perf = re.search(r"^\s*desempenho: (.*)$", text, re.M)
    if perf:
        p = perf.group(1)
        idle = num(r"ociosa ([\d.]+) ms", p)
        # O renderer conta desde o commit; o documento veio antes.
        out["idle_ms"] = idle + doc if idle is not None and doc is not None else None
        out["js_ms"] = num(r"JS ([\d.]+) ms", p)
        out["parse_ms"] = num(r"parser ([\d.]+) ms", p)
        out["parse_mb"] = num(r"em ([\d.]+) MB", p)
        top = num(r"compilação ([\d.]+) ms", p) or 0.0
        lazy = num(r"\+ ([\d.]+) ms sob demanda", p) or 0.0
        out["compile_ms"] = top + lazy
        out["gc_ms"] = num(r"coletor ([\d.]+) ms", p)
        out["gc_max_ms"] = num(r"maior ([\d.]+) ms", p)
        out["style_ms"] = num(r"estilo ([\d.]+) ms", p)
        out["layout_ms"] = num(r"· layout ([\d.]+) ms", p)
        out["raster_ms"] = num(r"raster ([\d.]+) ms", p)
    out["js_heap_mb"] = num(r"js memória: heap ([\d.]+) MB", text)
    m = re.search(r"assentada .*?renderer \(pid \d+\) [\d.]+ MB \(pico [\d.]+, privada ([\d.]+)\)", text)
    out["private_mb"] = float(m.group(1)) if m else None
    m = re.search(r"em segundo plano:.*?renderer \(pid \d+\) [\d.]+ MB \(pico [\d.]+, privada ([\d.]+)\)", text)
    out["bg_private_mb"] = float(m.group(1)) if m else None
    m = re.search(r"CPU parada: em primeiro plano .*?\(([\d.]+)%\).*?em segundo plano .*?\(([\d.]+)%\)", text)
    if m:
        out["idle_cpu_pct"] = float(m.group(1))
        out["bg_cpu_pct"] = float(m.group(2))
    # Páginas com animações contínuas nunca param: a CPU por quadro separa
    # "ficou mais barato" de "agora desenha mais quadros".
    m = re.search(r"CPU parada: em primeiro plano ([\d.]+) ms de CPU em [\d.]+ ms \([\d.]+%\) · (\d+) quadros", text)
    if m:
        frames = int(m.group(2))
        out["idle_frames"] = frames
        out["idle_cpu_per_frame_ms"] = float(m.group(1)) / frames if frames else None
    out["requests"] = len(re.findall(r"^\[rede\]\s+\d+ ms", text, re.M))
    return out


def parse_scroll(text: str) -> dict:
    out: dict = {}
    m = re.search(r"custo do quadro no renderer: (\d+) quadros · média ([\d.]+) ms · p50 ([\d.]+) · p95 ([\d.]+)", text)
    if m:
        out["scroll_p50_ms"] = float(m.group(3))
        out["scroll_p95_ms"] = float(m.group(4))
    out["scroll_fps"] = num(r"([\d.]+) quadros/s", text)
    return out


def run(cmd: list[str], env: dict, timeout: int) -> str:
    try:
        p = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8",
                           errors="replace", timeout=timeout, env=env)
        return p.stdout + "\n" + p.stderr
    except subprocess.TimeoutExpired:
        return ""


def median(vals):
    vals = [v for v in vals if v is not None]
    return statistics.median(vals) if vals else None


def fmt(v, unit):
    if v is None:
        return "—"
    if unit == "MB":
        return f"{v:.1f}"
    if unit == "%":
        return f"{v:.1f}"
    if unit == "q/s":
        return f"{v:.0f}"
    return f"{v:.0f}" if v >= 10 else f"{v:.1f}"


def main() -> int:
    for f in (sys.stdout, sys.stderr):
        f.reconfigure(encoding="utf-8")
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--rush")
    ap.add_argument("--runs", type=int, default=5)
    ap.add_argument("--label", default="run")
    ap.add_argument("--sites", default=",".join(s for s, _ in SITES),
                    help="ids separados por vírgula (" + ", ".join(s for s, _ in SITES) + ")")
    ap.add_argument("--idle-ms", type=int, default=4000, help="janela de CPU parada (ms)")
    ap.add_argument("--no-scroll", action="store_true")
    ap.add_argument("--compare", help="JSON de uma execução anterior")
    ap.add_argument("--timeout", type=int, default=120)
    args = ap.parse_args()

    rush = find_rush(args.rush)
    wanted = set(args.sites.split(","))
    sites = [(i, u) for i, u in SITES if i in wanted]
    env = dict(os.environ, RUSH_PERF="1", RUSH_NET_LOG="1")
    shot = pathlib.Path(tempfile.gettempdir()) / "rush-perf-shot.png"
    raw: dict[str, list[dict]] = {i: [] for i, _ in sites}
    for r in range(args.runs):
        for sid, url in sites:
            t = time.time()
            text = run([str(rush), "--shot", url, str(shot), "1280", "800", "--isolated", "--js",
                        "--idle-ms", str(args.idle_ms)], env, args.timeout)
            m = parse_shot(text)
            if not args.no_scroll:
                m.update(parse_scroll(run([str(rush), "--bench-scroll", url, "1280", "800", "1",
                                           "--isolated"], env, args.timeout)))
            raw[sid].append(m)
            print(f"[{r + 1}/{args.runs}] {sid}: {time.time() - t:.0f} s · "
                  + " · ".join(f"{k}={fmt(m.get(k), u)}" for k, _, u in METRICS[:3]), file=sys.stderr)

    med = {sid: {k: median([m.get(k) for m in runs]) for k, _, _ in METRICS}
           for sid, runs in raw.items()}
    base = None
    if args.compare:
        base = json.loads(pathlib.Path(args.compare).read_text(encoding="utf-8"))["median"]

    print(f"\n### {args.label} — mediana de {args.runs} execuções ({rush})\n")
    head = "| métrica | " + " | ".join(sid for sid, _ in sites) + " |"
    print(head)
    print("|" + "---|" * (len(sites) + 1))
    for k, label, unit in METRICS:
        cells = []
        for sid, _ in sites:
            v = med[sid].get(k)
            if base and sid in base:
                cells.append(f"{fmt(base[sid].get(k), unit)} → {fmt(v, unit)}")
            else:
                cells.append(fmt(v, unit))
        print(f"| {label} ({unit}) | " + " | ".join(cells) + " |")

    RESULTS.mkdir(parents=True, exist_ok=True)
    out = RESULTS / f"perf-{args.label}.json"
    out.write_text(json.dumps({"label": args.label, "runs": args.runs, "median": med, "raw": raw},
                              indent=1, ensure_ascii=False), encoding="utf-8")
    print(f"\nsalvo em {out}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
