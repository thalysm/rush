#!/usr/bin/env python3
"""Varredura de compatibilidade: abre cada site no Rush e num navegador de
referência (Edge/Chrome sem janela) e junta as duas capturas numa imagem.

    python tools/varredura.py SAIDA [--sites arquivo.txt] [--so nome,nome]
                              [--exe caminho] [--jobs 3] [--sem-ref]

Em SAIDA ficam `<nome>.png` (Rush | referência), `<nome>.log` (saída do Rush)
e `resumo.md`. A captura do navegador de referência é guardada e reaproveitada.
Precisa do Pillow.
"""
import argparse
import concurrent.futures as cf
import os
import re
import shutil
import subprocess
import tempfile
import time
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageStat

W, H = 1280, 800
RAIZ = Path(__file__).resolve().parent.parent

SITES = {
    # busca e portais
    # O Google fica de fora: buscas em série marcam a rede de quem roda a
    # varredura como robô e a verificação passa a aparecer para a pessoa.
    "duckduckgo": "https://duckduckgo.com/?q=rust+linguagem",
    "bing": "https://www.bing.com/search?q=rust+linguagem",
    "uol": "https://www.uol.com.br/",
    "g1": "https://g1.globo.com/",
    "folha": "https://www.folha.uol.com.br/",
    "bbc": "https://www.bbc.com/portuguese",
    "nytimes": "https://www.nytimes.com/",
    "guardian": "https://www.theguardian.com/international",
    # referência e documentação
    "wikipedia": "https://pt.wikipedia.org/wiki/Brasil",
    "mdn": "https://developer.mozilla.org/pt-BR/docs/Web/CSS",
    "rustdoc": "https://doc.rust-lang.org/std/vec/struct.Vec.html",
    "stackoverflow": "https://stackoverflow.com/questions",
    "w3c": "https://www.w3.org/",
    "archive": "https://archive.org/",
    # desenvolvimento
    "github": "https://github.com/rust-lang/rust",
    "gitlab": "https://about.gitlab.com/",
    "npm": "https://www.npmjs.com/package/react",
    "react": "https://react.dev/",
    "vue": "https://vuejs.org/",
    "svelte": "https://svelte.dev/",
    "angular": "https://angular.dev/",
    "nextjs": "https://nextjs.org/",
    "tailwind": "https://tailwindcss.com/",
    "vercel": "https://vercel.com/",
    "stripe": "https://stripe.com/br",
    # vídeo e redes
    "youtube": "https://www.youtube.com/watch?v=aqz-KE-bpKQ",
    "vimeo": "https://vimeo.com/",
    "twitch": "https://www.twitch.tv/",
    "reddit": "https://www.reddit.com/r/rust/",
    "hackernews": "https://news.ycombinator.com/",
    "bluesky": "https://bsky.app/",
    "linkedin": "https://www.linkedin.com/",
    "netflix": "https://www.netflix.com/br/",
    "spotify": "https://open.spotify.com/",
    # comércio e serviços
    "amazon": "https://www.amazon.com.br/",
    "mercadolivre": "https://www.mercadolivre.com.br/",
    "magalu": "https://www.magazineluiza.com.br/",
    "booking": "https://www.booking.com/index.pt-br.html",
    "airbnb": "https://www.airbnb.com.br/",
    "ifood": "https://www.ifood.com.br/",
    "nubank": "https://nubank.com.br/",
    "govbr": "https://www.gov.br/pt-br",
    # aplicativos
    "maps": "https://www.google.com/maps",
    "osm": "https://www.openstreetmap.org/",
    "figma": "https://www.figma.com/",
    "notion": "https://www.notion.com/",
    "discord": "https://discord.com/",
    "apple": "https://www.apple.com/br/",
    "microsoft": "https://www.microsoft.com/pt-br",
    # alvos do projeto
    "tikritica": "https://tikritica.com/",
    "atlastreino": "https://atlastreino.com/",
}


def navegador_ref():
    for base in ("ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"):
        for rel in (r"Microsoft\Edge\Application\msedge.exe", r"Google\Chrome\Application\chrome.exe"):
            p = Path(os.environ.get(base, "")) / rel
            if p.is_file():
                return p
    return None


def sistema_escuro():
    """O navegador de referência segue o tema do Windows; o Rush tem de abrir
    os sites no mesmo, senão a comparação só mostra a troca de cores."""
    try:
        import winreg

        chave = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, chave) as k:
            return winreg.QueryValueEx(k, "AppsUseLightTheme")[0] == 0
    except (ImportError, OSError):
        return False


def matar(proc):
    """Encerra só a árvore do processo que esta ferramenta abriu."""
    subprocess.run(["taskkill", "/PID", str(proc.pid), "/T", "/F"], capture_output=True)


def rodar(cmd, limite, env=None):
    t = time.time()
    p = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, env=env)
    try:
        saida, _ = p.communicate(timeout=limite)
        estado = p.returncode
    except subprocess.TimeoutExpired:
        matar(p)
        saida, _ = p.communicate()
        estado = "tempo esgotado"
    return estado, saida.decode("utf-8", "replace"), time.time() - t


def um(nome, url, a, ref):
    destino = Path(a.saida)
    cru = destino / "cru"
    r_png, e_png = cru / f"{nome}-rush.png", cru / f"{nome}-ref.png"
    r_png.unlink(missing_ok=True)
    env = dict(os.environ, RUSH_PROFILE="")
    if sistema_escuro():
        env.setdefault("RUSH_DARK", "1")
    estado, log, seg = rodar(
        [a.exe, "--shot", url, str(r_png), str(W), str(H), "--js", "--js-ms", str(a.js_ms), "--viewport"],
        a.limite, env)
    (destino / f"{nome}.log").write_text(f"{url}\nestado: {estado} em {seg:.1f} s\n\n{log}", encoding="utf-8")
    if ref and not e_png.is_file():
        perfil = tempfile.mkdtemp(prefix="varredura-")
        rodar([str(ref), "--headless=new", "--disable-gpu", "--hide-scrollbars", "--no-first-run",
               f"--user-data-dir={perfil}", f"--window-size={W},{H}", f"--screenshot={e_png.resolve()}", url], 60)
        # O Edge grava o arquivo num processo filho, um pouco depois de sair.
        for _ in range(20):
            if e_png.is_file():
                break
            time.sleep(0.25)
        shutil.rmtree(perfil, ignore_errors=True)
    quadro = Image.new("RGB", (W * 2 + 20, H + 40), (30, 30, 36))
    d = ImageDraw.Draw(quadro)
    d.text((10, 12), f"RUSH  {nome}  {url}", fill="white")
    d.text((W + 30, 12), "REFERENCIA", fill="white")
    ims = []
    for i, p in enumerate((r_png, e_png)):
        if p.is_file():
            im = Image.open(p).convert("RGB")
            im = im.crop((0, 0, W, H))
            ims.append(im)
            quadro.paste(im, (i * (W + 20), 40))
    quadro.resize((quadro.width // 2, quadro.height // 2), Image.LANCZOS).save(destino / f"{nome}.png")
    dif = ""
    if len(ims) == 2:
        peq = [im.resize((160, 100), Image.BOX) for im in ims]
        dif = f"{sum(ImageStat.Stat(ImageChops.difference(*peq)).mean) / 3 / 2.55:.0f}%"
    m = re.search(r"erros: (\d+)", log)
    heap = re.search(r"heap ([\d.]+) MB", log)
    return (nome, estado if r_png.is_file() else f"SEM CAPTURA ({estado})", f"{seg:.1f}",
            m.group(1) if m else "?", heap.group(1) if heap else "?", dif)


def main():
    p = argparse.ArgumentParser()
    p.add_argument("saida")
    p.add_argument("--sites")
    p.add_argument("--so")
    p.add_argument("--exe", default=str(RAIZ / "target/release/rush.exe"))
    p.add_argument("--jobs", type=int, default=3)
    p.add_argument("--js-ms", type=int, default=8000)
    p.add_argument("--limite", type=int, default=90)
    p.add_argument("--sem-ref", action="store_true")
    a = p.parse_args()
    sites = SITES
    if a.sites:
        linhas = [x.split() for x in Path(a.sites).read_text(encoding="utf-8").splitlines() if x.strip()]
        sites = {n: u for n, u in linhas}
    if a.so:
        sites = {n: sites[n] for n in a.so.split(",")}
    (Path(a.saida) / "cru").mkdir(parents=True, exist_ok=True)
    ref = None if a.sem_ref else navegador_ref()
    with cf.ThreadPoolExecutor(a.jobs) as ex:
        linhas = list(ex.map(lambda x: um(x[0], x[1], a, ref), sites.items()))
    tab = ["| site | estado | s | erros JS | heap MB | diferença |", "|---|---|---|---|---|---|"]
    tab += ["| " + " | ".join(map(str, x)) + " |" for x in linhas]
    (Path(a.saida) / "resumo.md").write_text("\n".join(tab) + "\n", encoding="utf-8")
    print("\n".join(tab))


if __name__ == "__main__":
    main()
