#!/usr/bin/env python3
"""
Medição automática do Rush vs Chromium (Etapa 0).

Uso:
  python bench/measure.py --suite wpt --label baseline
  python bench/measure.py --suite sites --label baseline --jobs 4
  python bench/measure.py --suite all --baseline bench/results/baseline.json --label after-css

Requisitos: apenas Python 3.10+ (stdlib), rush.exe compilado e Chrome/Edge instalado.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import datetime as dt
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import time
from typing import Any

ROOT = pathlib.Path(__file__).resolve().parent.parent
BENCH_DIR = ROOT / "bench"
RESULTS_DIR = BENCH_DIR / "results"
WPT_DIR = BENCH_DIR / "wpt"
SITES_FILE = BENCH_DIR / "sites.json"


def find_rush(explicit: str | None) -> pathlib.Path:
    if explicit:
        p = pathlib.Path(explicit)
        if p.exists():
            return p
        raise FileNotFoundError(f"rush não encontrado em {p}")
    for rel in ("target/release/rush.exe", "target/debug/rush.exe", "target/release/rush", "target/debug/rush"):
        p = ROOT / rel
        if p.exists():
            return p
    raise FileNotFoundError("Binário rush não encontrado. Compile com `cargo build --release -p rush` ou `cargo build -p rush`.")


def find_chrome(explicit: str | None) -> pathlib.Path:
    if explicit:
        p = pathlib.Path(explicit)
        if p.exists():
            return p
        raise FileNotFoundError(f"Chromium não encontrado em {p}")
    candidates = [
        os.environ.get("CHROME_BIN", ""),
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        os.path.expandvars(r"%LOCALAPPDATA%\Google\Chrome\Application\chrome.exe"),
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
    ]
    for c in candidates:
        if c and pathlib.Path(c).exists():
            return pathlib.Path(c)
    for name in ("chrome", "chromium", "chromium-browser", "google-chrome", "msedge"):
        found = shutil.which(name)
        if found:
            return pathlib.Path(found)
    raise FileNotFoundError("Chrome/Chromium/Edge não encontrado. Passe --chrome <caminho>.")


def parse_rush_report(text: str) -> dict[str, Any]:
    out: dict[str, Any] = {}
    patterns = {
        "nodes": r"nós:\s*(\d+)",
        "sheets": r"folhas:\s*(\d+)",
        "doc_ms": r"documento:\s*(\d+)\s*ms",
        "fetch_ms": r"subrecursos:\s*(\d+)\s*ms",
        "load_ms": r"total:\s*(\d+)\s*ms",
        "layout_ms": r"layout:\s*(\d+)\s*ms",
        "items": r"itens:\s*(\d+)",
        "height": r"altura:\s*([\d.]+)px",
    }
    for key, pat in patterns.items():
        m = re.search(pat, text)
        if m:
            val = m.group(1)
            out[key] = float(val) if key == "height" else int(val)
    js_errors = re.findall(r"(?:erro|Error|Exception|Illegal invocation|Cannot read properties)[^\n]*", text)
    if js_errors:
        out["js_errors"] = js_errors[:10]
    return out


def parse_compare_report(text: str) -> tuple[float | None, float | None]:
    m_sim = re.search(r"semelhança:\s*([\d.]+)%", text)
    m_rmse = re.search(r"RMSE:\s*([\d.]+)", text)
    sim = float(m_sim.group(1)) if m_sim else None
    rmse = float(m_rmse.group(1)) if m_rmse else None
    return sim, rmse


def run_cmd(cmd: list[str], timeout: int) -> tuple[int, str, str, float]:
    t0 = time.perf_counter()
    try:
        proc = subprocess.run(
            cmd,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout,
        )
        elapsed_ms = (time.perf_counter() - t0) * 1000.0
        return proc.returncode, proc.stdout, proc.stderr, elapsed_ms
    except subprocess.TimeoutExpired:
        elapsed_ms = (time.perf_counter() - t0) * 1000.0
        return -1, "", f"timeout após {timeout}s", elapsed_ms


def measure_one(
    item: dict[str, Any],
    rush_bin: pathlib.Path,
    chrome_bin: pathlib.Path,
    shots_dir: pathlib.Path,
    width: int,
    height: int,
    timeout: int,
    force_js: bool | None,
    reuse_chrome: bool,
) -> dict[str, Any]:
    cid = item["id"]
    url = item["url"]
    use_js = item.get("js", False) if force_js is None else force_js

    rush_png = shots_dir / f"{cid}.rush.png"
    chrome_png = shots_dir / f"{cid}.chrome.png"

    # 1. Rush capture
    rush_cmd = [str(rush_bin), "--shot", url, str(rush_png), str(width), str(height), "--viewport"]
    if use_js:
        rush_cmd.append("--js")
    r_code, r_out, r_err, r_wall_ms = run_cmd(rush_cmd, timeout)
    r_metrics = parse_rush_report(r_out + "\n" + r_err)

    res: dict[str, Any] = {
        "id": cid,
        "url": url,
        "suite": item["suite"],
        "category": item.get("category", ""),
        "js": use_js,
        "rush_ok": r_code == 0 and rush_png.exists(),
        "rush_wall_ms": round(r_wall_ms, 1),
        "metrics": r_metrics,
    }
    if not res["rush_ok"]:
        res["rush_error"] = (r_err or r_out).strip()[:300]
        return res

    # 2. Chrome capture (reusable if requested and already present)
    if not (reuse_chrome and chrome_png.exists()):
        chrome_cmd = [
            str(chrome_bin),
            "--headless=new",
            "--disable-gpu",
            "--hide-scrollbars",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            f"--window-size={width},{height}",
            "--virtual-time-budget=3000",
            f"--screenshot={chrome_png}",
            url,
        ]
        c_code, c_out, c_err, c_wall_ms = run_cmd(chrome_cmd, timeout)
        res["chrome_wall_ms"] = round(c_wall_ms, 1)
        res["chrome_ok"] = c_code == 0 and chrome_png.exists()
        if not res["chrome_ok"]:
            res["chrome_error"] = (c_err or c_out).strip()[:300]
            return res
    else:
        res["chrome_ok"] = True
        res["chrome_reused"] = True

    # 3. Compare via rush --compare
    cmp_cmd = [str(rush_bin), "--compare", str(rush_png), str(chrome_png), "4", "4"]
    cmp_code, cmp_out, cmp_err, _ = run_cmd(cmp_cmd, 30)
    if cmp_code == 0:
        sim, rmse = parse_compare_report(cmp_out)
        res["similarity_pct"] = sim
        res["rmse"] = rmse
    else:
        res["compare_error"] = (cmp_err or cmp_out).strip()[:300]

    return res


def collect_items(suite: str, filt: str | None) -> list[dict[str, Any]]:
    items: list[dict[str, Any]] = []
    if suite in ("wpt", "all") and WPT_DIR.exists():
        for html in sorted(WPT_DIR.glob("*.html")):
            cid = f"wpt/{html.stem}"
            items.append({
                "id": cid.replace("/", "_"),
                "url": html.resolve().as_uri(),
                "suite": "wpt",
                "category": html.stem.split("-")[0],
                "js": True,
            })
    if suite in ("sites", "all") and SITES_FILE.exists():
        sites = json.loads(SITES_FILE.read_text(encoding="utf-8"))
        for s in sites:
            s = dict(s)
            s["suite"] = "sites"
            items.append(s)
    if filt:
        pat = re.compile(filt, re.IGNORECASE)
        items = [it for it in items if pat.search(it["id"]) or pat.search(it["url"]) or pat.search(it.get("category", ""))]
    return items


def summarize(results: list[dict[str, Any]]) -> dict[str, Any]:
    scored = [r for r in results if r.get("similarity_pct") is not None]
    avg_sim = sum(r["similarity_pct"] for r in scored) / len(scored) if scored else 0.0
    avg_rmse = sum(r["rmse"] for r in scored) / len(scored) if scored else 0.0
    layout_times = [r["metrics"]["layout_ms"] for r in results if "layout_ms" in r.get("metrics", {})]
    avg_layout = sum(layout_times) / len(layout_times) if layout_times else 0.0
    wall_times = [r["rush_wall_ms"] for r in results if r.get("rush_ok")]
    avg_wall = sum(wall_times) / len(wall_times) if wall_times else 0.0
    return {
        "total": len(results),
        "scored": len(scored),
        "rush_failed": sum(1 for r in results if not r.get("rush_ok")),
        "chrome_failed": sum(1 for r in results if r.get("rush_ok") and not r.get("chrome_ok")),
        "avg_similarity_pct": round(avg_sim, 2),
        "avg_rmse": round(avg_rmse, 2),
        "avg_layout_ms": round(avg_layout, 1),
        "avg_wall_ms": round(avg_wall, 1),
    }


def print_report(results: list[dict[str, Any]], baseline: dict[str, Any] | None) -> None:
    base_map = {r["id"]: r for r in baseline.get("results", [])} if baseline else {}

    header = f"{'ID':<28} {'SIM%':>7} {'ΔSIM':>7} {'RMSE':>6} {'LAYOUT':>8} {'WALL':>8}  STATUS"
    print(header)
    print("-" * len(header))

    improved = 0
    regressed = 0
    for r in results:
        cid = r["id"]
        sim = r.get("similarity_pct")
        rmse = r.get("rmse")
        lay = r.get("metrics", {}).get("layout_ms")
        wall = r.get("rush_wall_ms")

        sim_s = f"{sim:6.2f}%" if sim is not None else "   ERR "
        rmse_s = f"{rmse:6.2f}" if rmse is not None else "   -  "
        lay_s = f"{lay:6d}ms" if lay is not None else "    -   "
        wall_s = f"{wall:6.0f}ms" if wall is not None else "    -   "

        delta_s = "      -"
        status = "OK" if sim is not None else (r.get("rush_error") or r.get("chrome_error") or "FAIL")[:40]
        if sim is not None and cid in base_map and base_map[cid].get("similarity_pct") is not None:
            d = sim - base_map[cid]["similarity_pct"]
            delta_s = f"{d:+6.2f}%"
            if d >= 0.5:
                status = "MELHOROU"
                improved += 1
            elif d <= -0.5:
                status = "REGREDIU"
                regressed += 1
            else:
                status = "IGUAL"

        print(f"{cid:<28} {sim_s:>7} {delta_s:>7} {rmse_s:>6} {lay_s:>8} {wall_s:>8}  {status}")

    s = summarize(results)
    print("-" * len(header))
    print(
        f"RESUMO: {s['scored']}/{s['total']} comparados · "
        f"média {s['avg_similarity_pct']:.2f}% · RMSE {s['avg_rmse']:.2f} · "
        f"layout médio {s['avg_layout_ms']:.1f}ms · tempo médio {s['avg_wall_ms']:.0f}ms"
    )
    if baseline:
        bs = baseline.get("summary", {})
        d_sim = s["avg_similarity_pct"] - bs.get("avg_similarity_pct", 0.0)
        d_lay = s["avg_layout_ms"] - bs.get("avg_layout_ms", 0.0)
        print(
            f"VS BASELINE: Δmédia {d_sim:+.2f}% · Δlayout {d_lay:+.1f}ms · "
            f"melhorou {improved} · regrediu {regressed}"
        )


def main() -> int:
    ap = argparse.ArgumentParser(description="Medição automática Rush vs Chromium")
    ap.add_argument("--suite", choices=("wpt", "sites", "all"), default="wpt")
    ap.add_argument("--filter", default=None, help="Regex para filtrar IDs/URLs/categorias")
    ap.add_argument("--label", default="run", help="Rótulo do relatório")
    ap.add_argument("--baseline", default=None, help="JSON anterior para comparar regressões")
    ap.add_argument("--rush", default=None, help="Caminho para rush.exe")
    ap.add_argument("--chrome", default=None, help="Caminho para chrome.exe/msedge.exe")
    ap.add_argument("--width", type=int, default=1280)
    ap.add_argument("--height", type=int, default=800)
    ap.add_argument("--timeout", type=int, default=35)
    ap.add_argument("--jobs", type=int, default=4)
    ap.add_argument("--js", dest="force_js", action="store_true", default=None)
    ap.add_argument("--no-js", dest="force_js", action="store_false")
    ap.add_argument("--reuse-chrome", action="store_true", help="Reaproveita capturas do Chrome já salvas")
    args = ap.parse_args()

    rush_bin = find_rush(args.rush)
    chrome_bin = find_chrome(args.chrome)
    items = collect_items(args.suite, args.filter)
    if not items:
        print("Nenhum caso selecionado.", file=sys.stderr)
        return 1

    RESULTS_DIR.mkdir(parents=True, exist_ok=True)
    shots_dir = RESULTS_DIR / "shots"
    shots_dir.mkdir(parents=True, exist_ok=True)

    baseline = None
    if args.baseline:
        baseline = json.loads(pathlib.Path(args.baseline).read_text(encoding="utf-8"))

    print(f"Rush:   {rush_bin}")
    print(f"Chrome: {chrome_bin}")
    print(f"Casos:  {len(items)} ({args.suite}) · viewport {args.width}x{args.height} · jobs={args.jobs}\n")

    results: list[dict[str, Any]] = []
    with concurrent.futures.ThreadPoolExecutor(max_workers=max(1, args.jobs)) as ex:
        futs = [
            ex.submit(
                measure_one,
                it,
                rush_bin,
                chrome_bin,
                shots_dir,
                args.width,
                args.height,
                args.timeout,
                args.force_js,
                args.reuse_chrome,
            )
            for it in items
        ]
        for fut in futs:
            results.append(fut.result())

    print_report(results, baseline)

    ts = dt.datetime.now().strftime("%Y%m%d-%H%M%S")
    payload = {
        "timestamp": ts,
        "label": args.label,
        "suite": args.suite,
        "viewport": [args.width, args.height],
        "summary": summarize(results),
        "results": results,
    }
    out_file = RESULTS_DIR / f"{ts}-{args.label}.json"
    out_file.write_text(json.dumps(payload, indent=2, ensure_ascii=False), encoding="utf-8")
    (RESULTS_DIR / "latest.json").write_text(json.dumps(payload, indent=2, ensure_ascii=False), encoding="utf-8")
    print(f"\nSalvo em: {out_file}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
