"""Monta o instalador do Rush (um executável só, por usuário, sem administrador).

    python tools/instalador.py                     compila em release e gera, em target/instalador,
                                                   rush-<versão>-setup.exe e o .zip sem instalação
    python tools/instalador.py --perfil debug      usa o build de desenvolvimento
    python tools/instalador.py --sem-compilar      só empacota o que já existe
    python tools/instalador.py --conferir          instala, atualiza e remove num diretório
                                                   temporário, com o registro simulado

O instalador é o `rush-setup.exe` (apps/rush-setup) com os arquivos colados no
fim. Nada é baixado e nenhuma ferramenta de fora é usada.

O release sai com a biblioteca do Visual C++ dentro (abre em qualquer Windows
10/11) e sem os caminhos do computador que compilou, em target/pacote.
"""

import argparse
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import zipfile
from pathlib import Path

RAIZ = Path(__file__).resolve().parent.parent
SAIDA = RAIZ / "target" / "instalador"
ALVO = "x86_64-pc-windows-msvc"


def versao():
    t = (RAIZ / "Cargo.toml").read_text(encoding="utf-8")
    return re.search(r'^version = "([^"]+)"', t, re.M).group(1)


def compilar(perfil, tarefas):
    cmd = ["cargo", "build", "-p", "rush", "-p", "rush-setup"]
    env = dict(os.environ)
    if perfil == "release":
        cmd += ["--release", "--target", ALVO, "--target-dir", str(RAIZ / "target" / "pacote")]
        cargo = Path(env.get("CARGO_HOME") or Path.home() / ".cargo")
        # A última troca que casa vence: da pasta mais larga para a mais funda.
        trocas = [(Path.home(), "~"), (cargo, "cargo"), (RAIZ, "rush")]
        opcoes = ["-Ctarget-feature=+crt-static"]
        opcoes += [f"--remap-path-prefix={de}={para}" for de, para in trocas]
        env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(opcoes)
    if tarefas:
        cmd += ["-j", str(tarefas)]
    subprocess.run(cmd, cwd=RAIZ, env=env, check=True)


def montar(perfil):
    bins = RAIZ / "target" / perfil
    if perfil == "release":
        bins = RAIZ / "target" / "pacote" / ALVO / "release"
        casa = str(Path.home()).encode()
        assert casa not in (bins / "rush.exe").read_bytes(), "sobrou caminho deste computador"
    SAIDA.mkdir(parents=True, exist_ok=True)
    destino = SAIDA / f"rush-{versao()}-setup.exe"
    with tempfile.TemporaryDirectory(prefix="rush-pacote-") as t:
        t = Path(t)
        shutil.copy2(bins / "rush.exe", t)
        for f in ("LICENSE", "THIRD_PARTY_NOTICES.md"):
            shutil.copy2(RAIZ / f, t)
        shutil.copytree(RAIZ / "licenses", t / "licenses")
        subprocess.run([bins / "rush-setup.exe", "--pack", t, destino], check=True)
        solto = SAIDA / f"rush-{versao()}-windows-x64.zip"
        with zipfile.ZipFile(solto, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
            for f in arvore(t):
                z.write(t / f, f"rush-{versao()}/{f}")
    for f in (destino, solto):
        print(f"{f}: {f.stat().st_size / 1e6:.1f} MB")
    return destino


def arvore(d):
    return sorted(str(p.relative_to(d)).replace("\\", "/") for p in d.rglob("*") if p.is_file())


def conferir(setup):
    """Instalar, atualizar e remover de verdade, fora das pastas do usuário."""
    base = Path(tempfile.mkdtemp(prefix="rush-confere-"))
    try:
        dir_, menu, reg = base / "Rush com espaço", base / "atalhos", base / "registro.reg"
        env = dict(os.environ, RUSH_REG_DUMP=str(reg), RUSH_PROFILE=str(base / "perfil"))
        args = [setup, "--silent", "--dir", dir_, "--atalhos", menu]
        for vez in ("instalar", "atualizar"):
            subprocess.run(args, env=env, check=True)
            texto = reg.read_text(encoding="utf-16")
            assert (dir_ / "rush.exe").is_file(), vez
            assert "RegisteredApplications" in texto and "--open-url" in texto, vez
            assert "UserChoice" not in texto, vez
        shutil.copy2(reg, SAIDA / "registro-exemplo.reg")
        print("instalado:", *arvore(dir_), *arvore(menu), sep="\n  ")
        r = subprocess.run([dir_ / "rush.exe", "--icon-sheet", base / "icones"], env=env,
                           capture_output=True)
        assert r.returncode == 0, "o programa instalado não rodou"
        # O instalador cortado é recusado sem mexer em nada.
        ruim = base / "cortado.exe"
        b = bytearray(setup.read_bytes())
        b[-100] ^= 0xFF
        ruim.write_bytes(b)
        antes = arvore(dir_)
        r = subprocess.run([ruim, *args[1:]], env=env, capture_output=True)
        assert r.returncode == 1 and arvore(dir_) == antes, "aceitou um pacote estragado"
        # Outro programa (um antivírus, por exemplo) que abre um arquivo na hora
        # atrasa a remoção: ela insiste por alguns segundos. O código de saída
        # só é 0 se não sobrou nada.
        inicio = time.time()
        r = subprocess.run([dir_ / "desinstalar.exe", "--uninstall", "--silent"], env=env,
                           capture_output=True, text=True, encoding="utf-8")
        sobra = arvore(dir_) if dir_.exists() else []
        assert r.returncode == 0, f"código {r.returncode}: {r.stderr} {sobra}"
        assert not dir_.exists(), f"sobrou sem avisar: {sobra}"
        print(f"removido em {time.time() - inicio:.1f} s")
        assert not arvore(menu), "sobraram atalhos"
        texto = reg.read_text(encoding="utf-16")
        assert "[" not in texto, "sobrou registro:\n" + texto
        print("instalar, atualizar, recusar pacote estragado e remover: certo")
    finally:
        shutil.rmtree(base, ignore_errors=True)


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    p.add_argument("--perfil", choices=["release", "debug"], default="release")
    p.add_argument("--sem-compilar", action="store_true")
    p.add_argument("--conferir", action="store_true")
    p.add_argument("-j", type=int, dest="tarefas")
    a = p.parse_args()
    if os.name != "nt":
        sys.exit("só no Windows")
    if not a.sem_compilar:
        compilar(a.perfil, a.tarefas)
    setup = montar(a.perfil)
    if a.conferir:
        conferir(setup)


if __name__ == "__main__":
    main()
